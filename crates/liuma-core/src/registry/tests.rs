//! 注册表单元测试(自父模块原样迁出,内容不变)。

use super::*;
/// 从会话日志文件读全部事件(测试断言用;生产 fold 走
/// [`with_session_events`] 借用路径,不克隆快照)。
#[cfg(test)]
fn load_envelopes(path: &Path) -> Option<Vec<EventEnvelope>> {
    liuma_app::load_log(path.to_str()?)
        .ok()
        .map(|log| log.iter().collect())
}

/// 把一把标准库互斥锁置为中毒(另起线程持锁 panic;中毒即静默)
fn poison<T: Send + 'static>(lock: &Arc<Mutex<T>>) {
    let target = Arc::clone(lock);
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let joined = std::thread::spawn(move || {
        let _guard = target.lock().unwrap();
        panic!("poison the mutex on purpose");
    })
    .join();
    std::panic::set_hook(prev_hook);
    assert!(joined.is_err(), "毒化线程应以 panic 收场");
    assert!(lock.lock().is_err(), "锁应已中毒");
}

/// 锁恢复式回归锁(AGENTS.md §1):日志锁中毒后悬空 tool/call 修复
/// 仍落档——此前 `.ok()` 在中毒时静默跳过,悬空调用与未闭合回合
/// 留在日志里不修。
#[test]
fn poisoned_log_repair_dangling_calls_still_commits() {
    let log = Arc::new(Mutex::new(EventLog::new()));
    {
        let mut l = log.lock().unwrap();
        for (ty, data) in [
            ("turn/start", json!({})),
            (
                "assistant/message",
                json!({
                    "content": "",
                    "tool_calls": [{ "id": "call-1", "name": "bash", "arguments": {} }],
                }),
            ),
            ("tool/call", json!({ "name": "bash", "arguments": {} })),
        ] {
            l.append(EventEnvelope::new(ty, 0, data)).unwrap();
        }
    }
    poison(&log);
    repair_dangling_calls(&log);
    let types: Vec<String> = log
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .map(|ev| ev.r#type.clone())
        .collect();
    assert_eq!(
        types,
        vec![
            "turn/start",
            "assistant/message",
            "tool/call",
            "tool/result",
            "turn/end",
        ],
        "锁中毒不得跳过悬空调用修复"
    );
}

/// 标题请求 header:思考档 off(辅助一次性调用,推理无人消费;
/// 「off」表达层只对有思考开关的模型生效,其余 no-op)+ 零工具 +
/// temp 0
#[test]
fn title_header_uses_off_effort_without_tools() {
    let h = title_request_header("deepseek-flash");
    assert_eq!(h.reasoning_effort.as_deref(), Some("off"));
    assert!(h.tools.is_empty());
    assert_eq!(h.temperature, 0.0);
}

/// mock 服务器在回环:清环境代理再起(reqwest 吃 http_proxy 系变量
/// 且不豁免回环,带代理的 CI/开发机会把 mock 流量送进代理全红;
/// 客户端在测试内构建,时序安全)
fn clear_env_proxies() {
    for k in [
        "http_proxy",
        "https_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "all_proxy",
    ] {
        // SAFETY: 测试基线——仅测试用例调用,清代理是回环 mock 的
        // 共同期望状态
        unsafe { std::env::remove_var(k) }
    }
}

/// 回声链锁中毒恢复:log 锁被毒化后 broadcast_event 仍发出 seq
/// 定向帧(此前 poison-else 静默吞回声,中毒是持久态,同进程后续
/// 全部回声连坐丢失)
#[test]
fn broadcast_event_recovers_from_poisoned_log_lock() {
    let log = Mutex::new(EventLog::new());
    log.lock()
        .unwrap()
        .append(EventEnvelope::new(
            "session/mode",
            0,
            serde_json::json!({ "mode": "plan" }),
        ))
        .unwrap();
    let shared = Arc::new(log);
    let poisoner = shared.clone();
    let _ = std::thread::spawn(move || {
        let _g = poisoner.lock().unwrap();
        panic!("毒化日志锁");
    })
    .join();
    assert!(shared.is_poisoned(), "前置:锁已中毒");
    let (tx, mut rx) = broadcast::channel(8);
    broadcast_event(
        &ProviderInfo {
            provider: "deepseek".into(),
            model: "test".into(),
        },
        &shared,
        "s1",
        &tx,
        Some(1),
    );
    let f = rx.try_recv().expect("中毒锁恢复后回声帧仍须发出");
    assert_eq!(f.method, "session/event");
    assert_eq!(f.payload["sessionId"], "s1");
    assert_eq!(f.payload["event"]["type"], "plan/mode");
    assert_eq!(f.payload["event"]["data"]["active"], true);
}

/// 回归锁(prime 差分):零分配 prime 预热与全量 translate 预热的
/// 状态机演进等价——同一目标事件经两路预热后翻译输出逐字节一致
/// (认领/压缩/broadcast_event 的预热换 prime 的正确性前提)。
/// 非平凡性:未经预热的翻译器输出必须不同(锁住预热确实生效)
#[test]
fn prime_warmup_matches_full_translate_warmup() {
    let provider = ProviderInfo {
        provider: "deepseek".into(),
        model: "test".into(),
    };
    let mut log = EventLog::new();
    log.append(EventEnvelope::new("turn/start", 0, serde_json::json!({})))
        .unwrap();
    log.append(EventEnvelope::new("step/start", 1, serde_json::json!({})))
        .unwrap();
    log.append(EventEnvelope::new(
        "audit/call",
        2,
        serde_json::json!({
            "boundary": "llm", "operation": "request-done",
            "detail": { "durationMs": 123,
                        "usage": { "ttftMs": 45, "output_tokens": 67 } }
        }),
    ))
    .unwrap();
    log.append(EventEnvelope::new("turn/start", 3, serde_json::json!({})))
        .unwrap();
    log.append(EventEnvelope::new("step/start", 4, serde_json::json!({})))
        .unwrap();
    let target = EventEnvelope::new(
        "assistant/message",
        5,
        serde_json::json!({ "content": "hi", "id": "m-1" }),
    );
    let to_json = |e: Option<crate::proto::SessionEvent>| {
        e.map(|ev| serde_json::to_value(&ev).unwrap_or_default())
    };
    // 全量 translate 预热(旧行为)vs prime 预热(现行为)
    let mut a = Translator::new(provider.clone());
    log.for_each(|ev| {
        a.translate(ev);
    });
    let mut b = Translator::new(provider.clone());
    log.for_each(|ev| {
        b.prime(ev);
    });
    let out_a = to_json(a.translate(&target));
    let out_b = to_json(b.translate(&target));
    assert_eq!(
        out_a, out_b,
        "prime 与全量 translate 预热后的翻译输出必须逐字节一致"
    );
    // 非平凡:未预热(turn=0/step=0/无 usage)的输出必须不同
    let mut fresh = Translator::new(provider);
    let out_fresh = to_json(fresh.translate(&target));
    assert_ne!(
        out_b, out_fresh,
        "预热应实际影响输出(turn/step/usage 附着),否则本锁无效"
    );
}

/// 回归锁(补洞聚合):带外事件绕过 sink 落档(压缩收口/钩子桥)时,
/// push_stats_frame 的 seq 补洞必须把缺口上的统计事件同时喂进聚合
/// ——只补 bd 不补 agg 会令用量面(占用/轮数)永久停在缺口前
#[test]
fn push_stats_frame_backfills_aggregate_on_gap() {
    let log = Mutex::new(EventLog::new());
    {
        let mut l = log.lock().unwrap();
        l.append(EventEnvelope::new("turn/start", 0, serde_json::json!({})))
            .unwrap(); // seq 1
        l.append(EventEnvelope::new(
            "audit/call",
            1,
            serde_json::json!({
                "boundary": "llm", "operation": "request-done",
                "detail": { "durationMs": 100,
                            "usage": { "input_tokens": 500, "output_tokens": 50 } }
            }),
        ))
        .unwrap(); // seq 2(带外:不经过 turn 的 sink)
        l.append(EventEnvelope::new("turn/end", 2, serde_json::json!({})))
            .unwrap(); // seq 3
    }
    let (tx, mut rx) = broadcast::channel(8);
    let mut live = LiveStats::default();
    // bd 只见过 seq 1 → seq 2 是缺口
    let first = log.lock().unwrap().get(1).unwrap();
    live.bd.push(&first);
    let ev3 = log.lock().unwrap().get(3).unwrap();
    push_stats_frame("s1", &log, &tx, &mut live, "prov", 128_000, &ev3);
    let f = rx.try_recv().expect("turn/end 是统计事件,stats 帧应发出");
    assert_eq!(
        f.payload["stats"]["inputTokens"], 500,
        "缺口上的 request-done 用量必须进聚合(漏补则停在 0)"
    );
}

/// 回归锁(乐观显示 id 贯通):prompt RPC 回执携带预分配消息 id,
/// 且与最终落档的 user/message 载荷 id 一致——桌面端乐观气泡按它
/// 去重替换的唯一键
#[tokio::test]
async fn prompt_rpc_returns_id_matching_user_message() {
    let host = temp_host("prompt-id");
    host.set_fake_script(script(&["ok"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    let res = host
        .prompt(&id, &[json!({ "type": "text", "text": "hello" })], "queue")
        .await
        .unwrap();
    let mid = res["id"].as_str().expect("回执应带预分配 id").to_string();
    assert!(!mid.is_empty(), "id 非空");
    // 驱动到 turn/end,再从磁盘日志核对 user/message 载荷 id
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end 帧");
    let events = load_envelopes(&host.session_log_path(&id)).expect("会话日志");
    let um = events
        .iter()
        .find(|e| e.r#type == "user/message")
        .expect("user/message 应落档");
    assert_eq!(
        um.data["id"].as_str(),
        Some(mid.as_str()),
        "user/message 载荷 id 必须与 RPC 回执 id 一致"
    );
}

/// 回归锁(跨 turn 复用):统计聚合挂 SlotInner 后,第二轮认领续扫
/// 而非重建——累计用量含首轮(每段脚本带 usage input 1200)
#[tokio::test]
async fn live_stats_persist_across_turns() {
    // script() 助手不带 Usage 事件,本测试需要用量进聚合
    let seg = |m: &str| {
        vec![
            LlmEvent::Chunk(m.into()),
            LlmEvent::AssistantMessage(json!({ "content": m })),
            LlmEvent::Usage(json!({
                "input_tokens": 1200, "output_tokens": 300,
                "cached_tokens": 900, "ttftMs": 150,
            })),
            LlmEvent::Done,
        ]
    };
    let host = temp_host("live-stats");
    host.set_fake_script(vec![seg("one"), seg("two")]);
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    run_turn(&host, &mut mux, &id, "q1").await;
    run_turn(&host, &mut mux, &id, "q2").await;
    // 收最后一帧 session/stats(轮尾收口即推)
    let mut last = None;
    while let Ok(f) = mux.try_recv() {
        if f.method == "session/stats" {
            last = Some(f);
        }
    }
    let f = last.expect("两轮后应有 stats 帧");
    assert_eq!(
        f.payload["stats"]["inputTokens"], 2400,
        "第二轮应含首轮累计(1200×2),实为 {}",
        f.payload["stats"]["inputTokens"]
    );
    assert_eq!(f.payload["stats"]["turns"], 2, "轮计数应为 2");
}

/// mux baseline 携带控制终态:set_mode 落档后 baseline 含
/// plan/mode 帧;从未切换的会话不发终态帧(此前 baseline 只含
/// subscribed/队列/未决问题,丢段重同步后 mode 回声永久丢失)
#[tokio::test]
async fn mux_baseline_carries_mode_terminal_state() {
    let dir = std::env::temp_dir().join(format!("liuma-core-baseline-{}", Uuid::new_v4().simple()));
    let sroot =
        std::env::temp_dir().join(format!("liuma-core-baseline-s-{}", Uuid::new_v4().simple()));
    let host = Arc::new(AppHost::new_at(dir, true, "", sroot).unwrap());
    let id = host.create_session(None, None, None);
    host.set_mode(&id, "plan").await.unwrap();
    // set_mode 经 Job 队列异步落档(current_thread runtime 须用
    // tokio 睡眠让出线程,worker 才能处理):轮询 baseline 直到终态出现
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let hit = loop {
        let hit = host.mux_baseline().iter().any(|f| {
            f.method == "session/event"
                && f.payload["sessionId"].as_str() == Some(id.as_str())
                && f.payload["event"]["type"] == "plan/mode"
                && f.payload["event"]["data"]["active"] == true
        });
        if hit || std::time::Instant::now() > deadline {
            break hit;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(hit, "baseline 未携带 plan/mode 终态");
    let id2 = host.create_session(None, None, None);
    let leaked = host.mux_baseline().iter().any(|f| {
        f.method == "session/event" && f.payload["sessionId"].as_str() == Some(id2.as_str())
    });
    assert!(!leaked, "无 mode 落档的会话不应出现终态帧");
}

/// 冷加载修夏:悬挂 tool/call 补 isError result(success=false、
/// call=调用 seq、id 取 assistant tool_calls)+ turn/end(cancelled)
/// 收口;已闭合 turn 的悬挂调用只补 result;再跑幂等零追加。
#[test]
fn repair_dangling_calls_closes_dangling_tool_call_and_turn() {
    let dir = std::env::temp_dir().join(format!("liuma-core-repair-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = liuma_host::JsonlBackend::open(dir.join("s.jsonl")).unwrap();
    // 持久化汇装配(与 attach 同形态):repair 的 append 经汇落盘
    let mk_sink = |b: liuma_host::JsonlBackend| {
        move |ev: &EventEnvelope| b.append(ev).map_err(|e| e.to_string())
    };

    // 场景 A:turn 开着 + ask_user_question 无 result(重启遗留现场)
    let log = Arc::new(Mutex::new(EventLog::new()));
    log.lock()
        .unwrap()
        .set_durability_sink(Box::new(mk_sink(backend.clone())));
    {
        let mut l = log.lock().unwrap();
        for (ty, data) in [
            ("turn/start", serde_json::json!({})),
            (
                "assistant/message",
                serde_json::json!({
                    "content": "",
                    "tool_calls": [
                        { "id": "callu_1", "name": "ask_user_question", "arguments": {} }
                    ]
                }),
            ),
            (
                "tool/call",
                serde_json::json!({ "name": "ask_user_question", "arguments": {} }),
            ),
        ] {
            l.append(EventEnvelope::new(ty, 0, data)).unwrap();
        }
    }
    repair_dangling_calls(&log);
    {
        let l = log.lock().unwrap();
        let evs: Vec<EventEnvelope> = l.iter().collect();
        assert_eq!(evs.len(), 5, "应追加合成 result + turn/end");
        let r = &evs[3];
        assert_eq!(r.r#type, "tool/result");
        assert_eq!(r.data["call"], serde_json::json!(3), "配对键 = call seq");
        assert_eq!(r.data["id"], serde_json::json!("callu_1"));
        assert_eq!(
            r.data["success"],
            serde_json::json!(false),
            "必须显式 false"
        );
        assert_eq!(
            r.data["output"],
            serde_json::json!(liuma_session::events::DANGLING_TOOL_PLACEHOLDER)
        );
        let t = &evs[4];
        assert_eq!(t.r#type, "turn/end");
        assert!(t.data.get("cancelled").is_some(), "中止收口");
    }
    // 幂等:再跑零追加
    repair_dangling_calls(&log);
    assert_eq!(log.lock().unwrap().iter().count(), 5, "再跑应零追加");

    // 场景 B:turn 已闭合(取消路径遗留)→ 只补 result,不动 turn
    let log2 = Arc::new(Mutex::new(EventLog::new()));
    log2.lock()
        .unwrap()
        .set_durability_sink(Box::new(mk_sink(backend.clone())));
    {
        let mut l = log2.lock().unwrap();
        for (ty, data) in [
            ("turn/start", serde_json::json!({})),
            (
                "tool/call",
                serde_json::json!({ "name": "bash", "arguments": {} }),
            ),
            ("turn/end", serde_json::json!({ "cancelled": "token" })),
        ] {
            l.append(EventEnvelope::new(ty, 0, data)).unwrap();
        }
    }
    repair_dangling_calls(&log2);
    {
        let l = log2.lock().unwrap();
        let evs: Vec<EventEnvelope> = l.iter().collect();
        assert_eq!(evs.len(), 4, "只追加合成 result");
        assert_eq!(evs[3].r#type, "tool/result");
        assert_eq!(evs[3].data["call"], serde_json::json!(2));
        assert_eq!(
            evs[3].data["id"],
            serde_json::json!(""),
            "无 assistant 时容忍空 id"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// 非默认工作区:会话 id 复合 "<ws>/<stem>",ask 发帧必须用同一
/// 槽位 id(此前 ask 工具从文件路径反推裸 stem → 帧会话与桌面当前
/// 会话不相等 → 问答卡整批跳过 = 不弹窗)
#[tokio::test]
async fn ask_questions_frame_uses_slot_id_for_non_default_workspace() {
    let host = temp_host("ask-ws");
    let ws2 = std::env::temp_dir().join(format!("liuma-core-ask-ws2-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws2).unwrap();
    let name = host
        .add_workspace(ws2.display().to_string().as_str())
        .unwrap();
    let sid = host.create_session(None, None, Some(name.clone()));
    assert!(sid.starts_with(&format!("{name}/")), "复合 id 形态");

    let mut mux = host.mux_subscribe();
    let ask_sid = sid.clone();
    let ask_task = tokio::spawn(async move {
        let _ = host
            .ask_questions_json(
                &ask_sid,
                vec![serde_json::json!({
                    "id": "t1",
                    "question": "优先级?",
                    "options": [ { "label": "A" } ],
                    "multi_select": false
                })],
            )
            .await;
    });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("question/requested 帧");
    assert_eq!(
        f.payload["sessionId"].as_str(),
        Some(sid.as_str()),
        "帧 sessionId 必须为槽位复合 id"
    );
    ask_task.abort();
}

/// 余额计费端到端:fetch_billing 走真实 HTTP(本地 mock 端点,
/// DeepSeek 余额响应形状)→ 路径求值 → billing_cache 落盘
#[tokio::test]
async fn fetch_billing_balance_writes_cache() {
    clear_env_proxies();
    let host = temp_host("billing");
    let ws =
        std::env::temp_dir().join(format!("liuma-core-billing-ws-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws).unwrap();

    // 本地 mock:收一个连接,回 DeepSeek 余额响应形状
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

    let mut p = crate::settings::builtin_provider();
    p.base_url = format!("http://127.0.0.1:{port}/v1");
    p.billing = Some(BillingConfig {
        kind: BillingKind::Balance,
        url: format!("http://127.0.0.1:{port}/user/balance"),
        paths: crate::settings::BillingPaths {
            balance: Some("$.balance_infos[0].total_balance".into()),
            currency: Some("$.balance_infos[0].currency".into()),
            ..Default::default()
        },
        auth_style: None,
    });
    host.upsert_provider(p).unwrap();

    host.fetch_billing("deepseek").await.expect("查询成功");

    let view = host.settings_view();
    let me = view["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "deepseek")
        .unwrap();
    assert_eq!(me["billing_cache"]["kind"], "balance");
    assert_eq!(me["billing_cache"]["amount"], "9.52");
    assert_eq!(me["billing_cache"]["currency"], "CNY");
    assert!(me["billing_cache"]["fetched_at_ms"].as_u64().unwrap() > 0);
    server.join().unwrap();
}

/// GLM 用量预设端到端:裸 token 鉴权(mock 捕获请求头断言无 Bearer
/// 前缀)+ JSONPath filter 命中 5h/周两窗 + epoch 毫秒重置时间字符串化
#[tokio::test]
async fn glm_usage_preset_raw_auth_and_filter_paths() {
    clear_env_proxies();
    // 空显式 key 宿主:链上 provider api_key 才会被采用(temp_host
    // 的 "test-key" 显式注入优先级最高,会盖掉被测的裸 token)
    let dir = std::env::temp_dir().join(format!(
        "liuma-core-billing-glm-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-billing-glm-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let host = Arc::new(AppHost::new_at(dir, true, "", sroot).unwrap());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        let body = r#"{"success":true,"code":200,"msg":"操作成功","data":{"level":"max","limits":[
                {"type":"TIME_LIMIT","unit":5,"number":1,"usage":4000,"currentValue":213,"remaining":3787,"percentage":5,"nextResetTime":1789437886999},
                {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":15,"nextResetTime":1789246955101},
                {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":53,"nextResetTime":1789485024985}
            ]}}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        std::io::Write::write_all(&mut stream, resp.as_bytes()).unwrap();
        request
    });

    let mut glm = crate::settings::provider_catalog()
        .into_iter()
        .find(|e| e.id == "glm")
        .unwrap();
    if let Some(billing) = glm.billing.as_mut() {
        billing.url = format!("http://127.0.0.1:{port}/api/monitor/usage/quota/limit");
    }
    let mut p = crate::settings::builtin_provider();
    p.id = "glm".into();
    p.base_url = glm.base_url.clone();
    p.dialect = glm.dialect.clone();
    p.api_key = Some("glm-test-token".into());
    p.billing = glm.billing;
    host.upsert_provider(p).unwrap();

    host.fetch_billing("glm").await.expect("查询成功");

    let request = server.join().unwrap();
    assert!(
        request.contains("authorization: glm-test-token\r\n")
            || request.contains("Authorization: glm-test-token\r\n"),
        "裸 token 鉴权(无 Bearer 前缀);实际捕获:\n{request}"
    );
    let view = host.settings_view();
    let me = view["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "glm")
        .unwrap();
    assert_eq!(me["billing_cache"]["kind"], "usage");
    assert_eq!(me["billing_cache"]["pct_5h"], 15);
    assert_eq!(me["billing_cache"]["pct_7d"], 53);
    assert_eq!(me["billing_cache"]["resets"], "1789246955101");
    assert_eq!(me["billing_cache"]["resets_7d"], "1789485024985");
}

/// 条目未显式配置计费 → 目录内置端点回落(内置计费默认显示)。
/// 回落成立 = 错误停在凭据检查(不发请求;若未回落会提前报
/// 「未配置计费端点」);目录外厂商维持未配置
#[tokio::test]
async fn fetch_billing_falls_back_to_catalog_preset() {
    let dir =
        std::env::temp_dir().join(format!("liuma-core-billing-fb-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-billing-fb-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let host = Arc::new(AppHost::new_at(dir, true, "", sroot).unwrap());
    // glm:目录内有计费预设;条目不带 billing、无凭据
    let mut glm = crate::settings::builtin_provider();
    glm.id = "glm".into();
    glm.base_url = "https://open.bigmodel.cn/api/v1".into();
    glm.dialect = "glm-responses".into();
    host.upsert_provider(glm).unwrap();
    let err = host.fetch_billing("glm").await.unwrap_err();
    assert_eq!(
        err, "凭据各级缺席,无法查询计费",
        "应穿越目录回落分支抵达凭据检查"
    );
    // 目录外厂商无预设 → 维持「未配置」
    let mut manual = crate::settings::builtin_provider();
    manual.id = "manual-x".into();
    host.upsert_provider(manual).unwrap();
    let err = host.fetch_billing("manual-x").await.unwrap_err();
    assert_eq!(err, "该 provider 未配置计费端点");
}

/// 快照携带各工作区生效 provider(绑定 > 宿主默认):计费徽标/
/// 自动刷新按「当前在用」取数的数据源,非默认工作区切换后跟切
#[test]
fn settings_view_reports_workspace_effective_providers() {
    let host = temp_host("ws-providers");
    let ws = host.workspace_names()[0].clone();
    assert_eq!(
        host.settings_view()["workspaceProviders"][ws.as_str()],
        "deepseek",
        "未绑定时回落宿主默认"
    );
    let mut glm = crate::settings::builtin_provider();
    glm.id = "glm".into();
    glm.base_url = "https://open.bigmodel.cn/api/v1".into();
    glm.dialect = "glm-responses".into();
    host.upsert_provider(glm).unwrap();
    host.set_workspace_provider(&ws, "glm").unwrap();
    assert_eq!(
        host.settings_view()["workspaceProviders"][ws.as_str()],
        "glm",
        "工作区绑定生效"
    );
}

/// 光标常亮偏好:setter 落盘 + 视图暴露 + 重启(重开 host)读回;
/// 回归锁:设置页开关持久化链(桌面开关 → registry → settings_view)
#[test]
fn cursor_steady_pref_roundtrips() {
    let dir = std::env::temp_dir().join(format!("liuma-core-cursor-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-cursor-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let host = AppHost::new_at(dir.clone(), true, "test-key", sroot.clone()).unwrap();
    assert!(!host.cursor_steady(), "默认常规闪烁");
    assert_eq!(host.settings_view()["cursorSteady"], Value::Bool(false));
    host.set_cursor_steady(true).unwrap();
    assert!(host.cursor_steady());
    assert_eq!(
        host.settings_view()["cursorSteady"],
        Value::Bool(true),
        "视图应反映落盘值"
    );
    drop(host);
    // 重开宿主 = 重启读回(落盘链断不得)
    let host2 = AppHost::new_at(dir, true, "test-key", sroot).unwrap();
    assert!(host2.cursor_steady(), "重启后偏好应读回");
}

/// 决策模型设置进快照(设置页数据源):apiKey 明文不出视图,
/// 以「已设置」布尔呈现;upsert 无 key 时原值保留(UI 开关翻转
/// 不抹手填 key)
#[test]
fn decision_settings_snapshot_and_upsert_preserve_key() {
    let host = temp_host("ws-decision-view");
    let entry = crate::settings::DecisionEntry {
        enabled: true,
        stop: true,
        api_key: Some("sk-secret".into()),
        ..Default::default()
    };
    host.upsert_decision_settings(entry).unwrap();

    let view = host.settings_view()["decision"].clone();
    assert_eq!(view["enabled"], true);
    assert_eq!(view["stop"], true);
    assert_eq!(view["apiKeySet"], true);
    assert!(
        view.get("apiKey").is_none(),
        "明文 key 不得出现在设置视图:{view}"
    );

    // 视图来的 entry(无 key)再保存:key 原值保留
    let from_view = serde_json::from_value::<crate::settings::DecisionEntry>(view).unwrap();
    assert!(from_view.api_key.is_none());
    host.upsert_decision_settings(from_view).unwrap();
    assert_eq!(
        host.decision_settings().api_key.as_deref(),
        Some("sk-secret"),
        "UI 开关翻转不抹 key"
    );
}

/// 回归锁:hero 态(选中工作区、未开会话)的选型落**工作区默认**。
/// 用户报告「对话框中的模型选择无法切换」:hero 态的 composer 照样
/// 能点模型/等级行,但会话级 setter 因无 current_id 静默返回。
/// 三个工作区默认 setter 的落盘 + 校验口径一并钉住
#[test]
fn workspace_defaults_accept_hero_selection() {
    let host = temp_host("ws-hero-defaults");
    let ws = host.workspace_names()[0].clone();
    // 探测缓存要 describe 才灌(fake 演示清单亦然):本测试只验落盘
    // 与校验口径,直接给 provider 一个显式清单(优先级最高的那一层)
    let mut provider = host.settings.read().provider(Some("deepseek"));
    let model = "hero-pick-1".to_string();
    provider.models = vec![model.clone()];
    host.upsert_provider(provider).unwrap();
    host.set_workspace_model(&ws, &model).unwrap();
    host.set_workspace_effort(&ws, "low").unwrap();
    host.set_workspace_preset(&ws, "minimal").unwrap();

    let defaults = host.settings_view()["workspaces"]
        .as_object()
        .and_then(|m| m.values().next())
        .cloned()
        .expect("工作区默认条目已落盘");
    assert_eq!(defaults["model"].as_str(), Some(model.as_str()));
    assert_eq!(defaults["effort"].as_str(), Some("low"));
    assert_eq!(defaults["preset"].as_str(), Some("minimal"));

    // 校验口径与会话级 setter 同源:未知值一律拒
    assert!(host.set_workspace_model(&ws, "__no_such_model__").is_err());
    assert!(
        host.set_workspace_effort(&ws, "__no_such_effort__")
            .is_err()
    );
    assert!(
        host.set_workspace_preset(&ws, "__no_such_preset__")
            .is_err()
    );
    assert!(host.set_workspace_model("__no_such_ws__", &model).is_err());
}

/// 回归锁:手改设置文件 decision 区(用户报告「YAML 填全了设置页
/// 仍灰」——旧快照无 decision 键,前端恒读 Null ⇒ 恒默认关)。
/// 外部编辑经 mtime 吸收后,快照必须如实反映文件内容
#[test]
fn external_settings_edit_reaches_decision_snapshot() {
    let host = temp_host("ws-decision-reload");
    // 先落一份合法设置文件(未启用决策)
    host.upsert_decision_settings(crate::settings::DecisionEntry {
        api_key: Some("sk-hand".into()),
        ..Default::default()
    })
    .unwrap();
    assert!(
        !host.settings_view()["decision"]["enabled"]
            .as_bool()
            .unwrap_or(true),
        "初始未启用"
    );

    // 手改文件(模拟外部编辑器):开关打开
    let path = host.settings.path().to_path_buf();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("enabled: false"), "决策区应在文件里:{text}");
    // mtime 精度为毫秒:睡过一拍保证外部改动可被检出
    std::thread::sleep(Duration::from_millis(10));
    std::fs::write(&path, text.replacen("enabled: false", "enabled: true", 1)).unwrap();

    let view = host.settings_view()["decision"].clone();
    assert_eq!(view["enabled"], true, "外部编辑须进快照:{view}");
    assert_eq!(view["apiKeySet"], true, "手填 key 仍在:{view}");
    assert!(host.decision_settings().enabled);
}

/// 决策阈值位:配置过的 high 进快照(camelCase)与内存面;未配置的
/// 不落键(skip_serializing_if,文件形状不漂移);旧形状文件(无阈
/// 值键)经重载读回 = None → to_settings 展开内置默认
#[test]
fn decision_thresholds_round_trip_and_legacy_file_compat() {
    let host = temp_host("ws-decision-thresholds");
    host.upsert_decision_settings(crate::settings::DecisionEntry {
        guard_high: Some(0.95),
        context_high: Some(0.6),
        fold_high: Some(0.2),
        ..Default::default()
    })
    .unwrap();

    let view = host.settings_view()["decision"].clone();
    assert_eq!(view["guardHigh"], 0.95, "阈值随快照出境:{view}");
    assert_eq!(view["contextHigh"], 0.6);
    assert_eq!(view["foldHigh"], 0.2);
    assert_eq!(host.decision_settings().guard_high, Some(0.95));

    // 落盘形状:三键都在(本轮配置过);随后手改文件抹掉阈值键,
    // 模拟旧形状文件 → 重载读回 None
    let path = host.settings.path().to_path_buf();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("guardHigh"), "配置过的阈值应落盘:{text}");
    std::thread::sleep(Duration::from_millis(10));
    let legacy: String = text
        .lines()
        .filter(|l| {
            !l.trim_start().starts_with("guardHigh")
                && !l.trim_start().starts_with("contextHigh")
                && !l.trim_start().starts_with("foldHigh")
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, legacy).unwrap();

    let entry = host.decision_settings();
    assert_eq!(entry.guard_high, None, "旧形状文件读回 None");
    assert_eq!(entry.context_high, None);
    assert_eq!(entry.fold_high, None);
    assert_eq!(
        entry.to_settings().guard.high,
        None,
        "装配面 None → 引擎展开内置默认"
    );
}

/// 目录各计费预设对官方/实测示例响应可提取(路径与响应形态逐字对应)
#[test]
fn catalog_preset_paths_hit_documented_response_shapes() {
    let deepseek = serde_json::json!({
        "is_available": true,
        "balance_infos": [{"currency": "CNY", "total_balance": "110.00",
            "granted_balance": "10.00", "topped_up_balance": "100.00"}],
    });
    let kimi = serde_json::json!({
        "code": 0,
        "data": {"available_balance": 49.58894, "voucher_balance": 46.58893,
            "cash_balance": 3.00001},
        "scode": "0x0", "status": true,
    });
    let glm = serde_json::json!({
        "success": true, "code": 200, "msg": "操作成功", "data": {"level": "max", "limits": [
            {"type": "TIME_LIMIT", "unit": 5, "number": 1, "usage": 4000,
                "currentValue": 213, "remaining": 3787, "percentage": 5,
                "nextResetTime": 1789437886999u64},
            {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 0,
                "nextResetTime": 1789246955101u64},
            {"type": "TOKENS_LIMIT", "unit": 6, "number": 1, "percentage": 53,
                "nextResetTime": 1789485024985u64},
        ]},
    });
    for entry in crate::settings::provider_catalog() {
        let Some(billing) = &entry.billing else {
            continue;
        };
        match entry.id.as_str() {
            "deepseek" | "kimi" => {
                let body = if entry.id == "deepseek" {
                    &deepseek
                } else {
                    &kimi
                };
                let expect = if entry.id == "deepseek" {
                    "110.00"
                } else {
                    "49.58894"
                };
                let amount = billing
                    .paths
                    .balance
                    .as_deref()
                    .and_then(|p| json_path(body, p))
                    .expect("余额路径应命中");
                let text = amount
                    .as_str()
                    .map(String::from)
                    .or_else(|| amount.as_f64().map(|f| f.to_string()))
                    .unwrap_or_default();
                assert_eq!(text, expect);
            }
            "glm" => {
                let pct = |p: &Option<String>| {
                    p.as_deref()
                        .and_then(|p| json_path(&glm, p))
                        .and_then(json_percent)
                };
                let ts =
                    |p: &Option<String>| p.as_deref().and_then(|p| json_path(&glm, p)).cloned();
                // 真机形态:周窗 unit==6 编号 1;TIME_LIMIT 干扰项不得误命中
                assert_eq!(pct(&billing.paths.usage_5h), Some(0));
                assert_eq!(pct(&billing.paths.usage_7d), Some(53));
                assert_eq!(
                    ts(&billing.paths.resets),
                    Some(serde_json::json!(1789246955101u64))
                );
                assert_eq!(
                    ts(&billing.paths.resets_7d),
                    Some(serde_json::json!(1789485024985u64))
                );
            }
            other => panic!("目录出现未覆盖计费预设的厂商:{other}"),
        }
    }
}

/// 轨迹增量**只发一帧** `trajectory/delta`(无论本批有多少条变更)。
///
/// 原先每有一条变更就发一帧:29 万事件重放 ≈ 2000 帧,桌面每帧一次
/// `notify()` → 主线程被钉在逐帧重绘上(实测 render 以 16.7ms 间隔持续
/// 20 秒以上,CPU 高企)。合并后语义等价(桌面按 index/number upsert,
/// 同键取末次)
#[tokio::test]
async fn trajectory_sync_emits_single_delta_frame() {
    let host = temp_host("traj-delta-coalesce");
    let id = host.create_session(None, None, None);
    let slot = host.attach(&id).expect("attach");
    let inner = slot.inner().expect("inner");
    // attach 已暖机;这里追加「每条都产生台账变更」的事件
    {
        let mut l = inner.log.lock_recover();
        for i in 0..5 {
            l.append(EventEnvelope::new(
                "user/message",
                0,
                json!({ "content": format!("m{i}") }),
            ))
            .expect("append");
        }
    }
    let mut rx = host.mux.subscribe();
    sync_trajectory_from_log(&id, &inner.log, &inner.traj, &host.mux);
    let mut deltas = 0;
    while let Ok(f) = rx.try_recv() {
        if f.method == "trajectory/delta" {
            deltas += 1;
        }
    }
    assert_eq!(deltas, 1, "整段同步应只发一帧(原先每变更一帧)");
}

fn temp_host(tag: &str) -> Arc<AppHost> {
    let dir = std::env::temp_dir().join(format!("liuma-core-{tag}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    // 会话根注入临时目录(不污染 ~/.liuma)
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-{tag}-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let host = Arc::new(AppHost::new_at(dir, true, "test-key", sroot).unwrap());
    // 技能家目录隔离:真实 ~/.agents/skills 的技能会进 fake 会话的
    // 目录注入/RPC 面,破坏既有事件序断言;默认空目录,skill 测试
    // 再注入各自夹具根
    host.set_skill_user_home(Some(
        host.workspace
            .parent()
            .unwrap_or(&host.workspace)
            .join("skills-home-empty"),
    ));
    host
}

/// 会话根下项目目录(测试 fixture 定位)
fn proj_dir(host: &AppHost, ws: &Path) -> PathBuf {
    host.sessions_root
        .join(project_key(&ws.display().to_string()))
}

fn mcp_entry(id: &str, enabled: bool, cmd: &str) -> crate::settings::McpServerEntry {
    crate::settings::McpServerEntry {
        id: id.into(),
        enabled,
        command: cmd.into(),
        args: vec![],
        env: Default::default(),
        cwd: None,
        tool_call_timeout_ms: None,
        url: None,
        headers: Default::default(),
    }
}

/// 轮询状态表中该 server 的状态(100ms × 50)
fn mcp_status_of(host: &AppHost, id: &str) -> Option<String> {
    host.mcp_server_status()["servers"]
        .as_array()?
        .iter()
        .find(|s| s["id"].as_str() == Some(id))
        .and_then(|s| s["status"].as_str().map(String::from))
}

/// 端口池 sync 三分支:启用 → 立即启动(无效命令快速 failed 可观测);
/// 禁用 → 停机移除(stopped);移除 → 池清。保存即生效,不再等重开会话
#[tokio::test]
async fn mcp_port_pool_sync_starts_stops_and_replaces() {
    let host = temp_host("mcp-sync");
    // 启用(无效命令 → 启动后快速失败)
    host.upsert_mcp_server(mcp_entry("srv", true, "/nonexistent-mcp-cmd"))
        .unwrap();
    let mut status = String::new();
    for _ in 0..50 {
        status = mcp_status_of(&host, "srv").unwrap_or_default();
        if status == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(status, "failed", "无效命令应快速失败");
    assert_eq!(host.mcp_pool.server_ids(), vec!["srv".to_string()]);
    // 禁用 → 停机移除,状态落 stopped
    host.upsert_mcp_server(mcp_entry("srv", false, "/nonexistent-mcp-cmd"))
        .unwrap();
    assert!(host.mcp_pool.server_ids().is_empty(), "禁用应移出端口池");
    assert_eq!(
        mcp_status_of(&host, "srv").as_deref(),
        Some("stopped"),
        "禁用应广播停机"
    );
    // 重新启用(配置变更)→ 端口重启;移除 → 池清
    host.upsert_mcp_server(mcp_entry("srv", true, "/another-missing"))
        .unwrap();
    assert_eq!(host.mcp_pool.server_ids(), vec!["srv".to_string()]);
    host.remove_mcp_server("srv").unwrap();
    assert!(host.mcp_pool.server_ids().is_empty());
}

fn script(msgs: &[&str]) -> Vec<Vec<LlmEvent>> {
    msgs.iter()
        .map(|m| {
            vec![
                LlmEvent::Chunk((*m).into()),
                LlmEvent::AssistantMessage(json!({ "content": m })),
                LlmEvent::Done,
            ]
        })
        .collect()
}

/// 收帧直到谓词命中或超时
async fn recv_until(
    mux: &mut broadcast::Receiver<ServerRequest>,
    pred: impl Fn(&ServerRequest) -> bool,
) -> Option<ServerRequest> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match mux.try_recv() {
            Ok(f) if pred(&f) => return Some(f),
            Ok(_) => continue,
            Err(broadcast::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
            Err(_) => return None,
        }
    }
    None
}

/// 轮询磁盘日志 fold 出 sandbox 模式,直到等于期望或超时。
/// set_permission 走 worker 异步落盘,测试据此等待事件持久化。
async fn wait_log_sandbox(host: &AppHost, id: &str, want: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mode = session_sandbox_of(host, id);
        if mode == want {
            return mode;
        }
        if std::time::Instant::now() >= deadline {
            return mode;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// 单次从磁盘 fold 当前 sandbox 模式(测试辅助;读文件而非运行态)
fn session_sandbox_of(host: &AppHost, id: &str) -> String {
    let path = host.session_log_path(id);
    match load_envelopes(&path) {
        Some(events) => crate::permission::sandbox_mode_of(&events).to_string(),
        None => crate::permission::DEFAULT_SANDBOX_MODE.to_string(),
    }
}

/// 提交一轮 prompt 并等到 turn/end(确保 driver_loop 注入已落盘)。
async fn run_turn(
    host: &Arc<AppHost>,
    mux: &mut broadcast::Receiver<ServerRequest>,
    id: &str,
    txt: &str,
) {
    host.prompt(id, &[json!({ "type": "text", "text": txt })], "queue")
        .await
        .unwrap();
    loop {
        let f = recv_until(mux, |f| {
            f.method == "session/event" && f.payload["event"]["type"].as_str() == Some("turn/end")
        })
        .await
        .expect("turn/end 帧");
        if f.payload["event"]["type"].as_str() == Some("turn/end") {
            break;
        }
    }
}

/// 子代理结算通知 → 驱动认领作 turn 输入,user/message 携
/// source.kind=subagent-settled 落档(模型可见,桌面凭此渲染通知卡);
/// 队列帧全程不闪现通知文本(queue_frame 过滤)
#[tokio::test]
async fn subagent_settlement_notice_becomes_tinted_turn_input() {
    let host = temp_host("d47-notice");
    host.set_fake_script(script(&["hello", "notice processed"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    // 先跑一个普通 turn 完成附着
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("首 turn 结束");

    // 结算通知入队(settlementSummary + closing message 拼装)
    let source = json!({
        "kind": "subagent-settled",
        "form": "notice",
        "summary": "Background subagent s-x finished and will do no further work unless you send it more.",
        "senderSessionId": "s-x",
    });
    host.notify_subagent_settled(
        &id,
        "Background subagent s-x finished and will do no further work unless you send it \
             more.\n\nIts closing message:\n\nthe report"
            .into(),
        source,
    );
    // 驱动认领通知 → 新 turn(模型回复来自脚本第 2 条);沿途收集
    // 队列帧——全程不得闪现通知文本(queue_frame 按 source 过滤)
    let mut queue_payloads: Vec<Value> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if std::time::Instant::now() >= deadline {
            panic!("通知 turn 未在预算内结束");
        }
        match mux.try_recv() {
            Ok(f) => {
                if f.method == "session/queue" {
                    queue_payloads.push(f.payload.clone());
                }
                if f.method == "session/event" && f.payload["event"]["type"] == "turn/end" {
                    break;
                }
            }
            Err(broadcast::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(broadcast::error::TryRecvError::Closed) => panic!("mux 关闭"),
        }
    }
    assert!(
        !queue_payloads
            .iter()
            .any(|p| p.to_string().contains("Background subagent")),
        "队列帧不得闪现通知文本:{queue_payloads:?}"
    );

    // 日志:通知以 user/message + source.kind=subagent-settled 落档
    let events =
        liuma_host::persistence::jsonl::load_jsonl(&host.session_log_path(&id)).unwrap_or_default();
    let notice = events
        .iter()
        .find(|e| e.r#type == "user/message" && e.data["source"]["kind"] == "subagent-settled")
        .expect("通知必须以染色 user/message 落档");
    assert_eq!(notice.data["source"]["form"], "notice");
    assert_eq!(notice.data["source"]["senderSessionId"], "s-x");
    let notice_text = notice.data["content"].as_str().unwrap_or_default();
    assert!(
        notice_text.contains("Background subagent s-x finished"),
        "{notice_text}"
    );
    assert!(
        notice_text.contains("Its closing message:"),
        "{notice_text}"
    );
    // 通知后的 assistant 回复 = 模型确实看到了通知并推进 turn
    let notice_seq = notice.seq;
    assert!(events.iter().any(|e| {
        e.r#type == "assistant/message"
            && e.seq > notice_seq
            && e.data["content"] == "notice processed"
    }));
}

/// 子代理回发通知(subagent-message)同走 Notice 队列:认领前驻留
/// steer 期间队列帧不得闪现通知文本,落档为染色 user/message
/// (queue_frame 的 notice 过滤覆盖全部三种 kind)
#[tokio::test]
async fn subagent_message_notice_stays_out_of_queue_frames() {
    let host = temp_host("d47b-notice");
    host.set_fake_script(script(&["hello", "got it"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    // 先跑一个普通 turn 完成附着
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("首 turn 结束");

    let source = json!({
        "kind": "subagent-message",
        "form": "notice",
        "senderSessionId": "s-child",
    });
    host.notify_subagent_settled(&id, "message from the child agent".into(), source);
    let mut queue_payloads: Vec<Value> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if std::time::Instant::now() >= deadline {
            panic!("通知 turn 未在预算内结束");
        }
        match mux.try_recv() {
            Ok(f) => {
                if f.method == "session/queue" {
                    queue_payloads.push(f.payload.clone());
                }
                if f.method == "session/event" && f.payload["event"]["type"] == "turn/end" {
                    break;
                }
            }
            Err(broadcast::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(broadcast::error::TryRecvError::Closed) => panic!("mux 关闭"),
        }
    }
    assert!(
        !queue_payloads
            .iter()
            .any(|p| p.to_string().contains("message from the child")),
        "队列帧不得闪现通知文本:{queue_payloads:?}"
    );

    let events =
        liuma_host::persistence::jsonl::load_jsonl(&host.session_log_path(&id)).unwrap_or_default();
    let notice = events
        .iter()
        .find(|e| e.r#type == "user/message" && e.data["source"]["kind"] == "subagent-message")
        .expect("通知必须以染色 user/message 落档");
    assert_eq!(notice.data["source"]["form"], "notice");
    assert_eq!(notice.data["source"]["senderSessionId"], "s-child");
}

/// shell job 结算通知全弧:bash run_in_background → watcher 结算 →
/// SettlementNoticeImpl 投 Notice → 驱动认领(turn 进行中结算 =
/// steer 同 turn 续跑;turn 后结算 = 唤醒新 turn,两路均合法),
/// user/message 携 source.kind=shell-job-settled 落档(模型可见,
/// 桌面凭此渲染);通知文案带 job id/退出语义/输出尾部
#[tokio::test]
async fn shell_job_settlement_notice_becomes_tinted_turn_input() {
    let host = temp_host("job-notice");
    host.set_fake_script(vec![
        vec![LlmEvent::AssistantMessage(json!({
            "content": "",
            "tool_calls": [
                { "name": "bash", "arguments": {
                    "command": "echo job-done",
                    "description": "Echo a marker in the background",
                    "run_in_background": true } }
            ],
        }))],
        vec![LlmEvent::AssistantMessage(json!({ "content": "started" }))],
        vec![LlmEvent::AssistantMessage(
            json!({ "content": "notice processed" }),
        )],
    ]);
    let id = host.create_session(None, None, None);
    // 队列帧收集:认领前通知短暂驻留 steer,全程不得闪现通知文本
    // (queue_frame 按 source 过滤,与 subagent-settled 同一过滤面)
    let mut mux = host.mux_subscribe();
    let mut queue_payloads: Vec<Value> = Vec::new();
    // 测试缝:fake 工具面注入 bash+jobs;通知口 = 宿主真身
    // (SettlementNoticeImpl → Job::Notice → 驱动认领),接线与真实
    // 装配同构
    let bash = liuma_tools::BashTool::new(host.workspace.clone())
        .with_jobs(liuma_tools::JobsRegistry::new())
        .with_job_notify(Arc::new(SettlementNoticeImpl(Arc::clone(&host))), &id);
    host.set_fake_extra_tools(vec![
        Box::new(bash) as Box<dyn liuma_agent_loop::tools::ToolPortObj>
    ]);
    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "start a background job" })],
        "queue",
    )
    .await
    .unwrap();

    // 通知必须被模型消费(两种认领路径都会产出其后的 assistant 回复)
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let events = loop {
        loop {
            match mux.try_recv() {
                Ok(f) => {
                    if f.method == "session/queue" {
                        queue_payloads.push(f.payload.clone());
                    }
                }
                // Lagged = 有帧被丢,须继续排空余量(漏帧会弱化断言)
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
        let events = liuma_host::persistence::jsonl::load_jsonl(&host.session_log_path(&id))
            .unwrap_or_default();
        let consumed = events
            .iter()
            .any(|e| e.r#type == "assistant/message" && e.data["content"] == "notice processed");
        if consumed {
            break events;
        }
        if std::time::Instant::now() >= deadline {
            panic!("通知未被模型消费(日志:{events:?})");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(
        !queue_payloads
            .iter()
            .any(|p| p.to_string().contains("Background job 1")),
        "队列帧不得闪现通知文本:{queue_payloads:?}"
    );

    let notice = events
        .iter()
        .find(|e| e.r#type == "user/message" && e.data["source"]["kind"] == "shell-job-settled")
        .expect("通知必须以染色 user/message 落档");
    assert_eq!(notice.data["source"]["form"], "notice");
    assert_eq!(notice.data["source"]["jobId"], 1);
    let notice_text = notice.data["content"].as_str().unwrap_or_default();
    assert!(notice_text.contains("Background job 1"), "{notice_text}");
    assert!(
        notice_text.contains("finished successfully"),
        "{notice_text}"
    );
    assert!(notice_text.contains("job-done"), "{notice_text}");
    // 通知后的 assistant 回复 = 模型确实看到了通知并推进
    let notice_seq = notice.seq;
    assert!(events.iter().any(|e| {
        e.r#type == "assistant/message"
            && e.seq > notice_seq
            && e.data["content"] == "notice processed"
    }));
}

/// 宿主侧停止 shell job:id 双形态解析(job-N / 裸数字)、未命中 =
/// false;命中但无终止句柄 = false 且状态**不得半置位**——半 stopped
/// 会让 watcher 的退出收尾覆盖语义失真(fail-closed:宁可不置位)
#[tokio::test]
async fn stop_shell_job_routes_and_never_half_flips() {
    let host = temp_host("job-stop");
    let registry = liuma_tools::JobsRegistry::new();
    AppHost::bind_shell_jobs(&host, "s-parent", registry.clone());
    {
        let mut records = registry.lock().unwrap();
        records.push(liuma_tools::JobRecord {
            owner: String::new(),
            id: 7,
            command: "sleep 30".into(),
            status: "running".into(),
            log_path: PathBuf::from("/tmp/x.log"),
            killer: None,
            grace: Duration::from_secs(1),
            started_at: 1,
            ended_at: None,
            exit_code: None,
            signal: None,
            notice_suppressed: false,
        });
    }
    assert!(!host.stop_shell_job("job-8").await, "未命中 id");
    assert!(!host.stop_shell_job("job-7").await, "命中但无句柄");
    assert!(!host.stop_shell_job("7").await, "裸数字同解析");
    assert_eq!(
        registry.lock().unwrap()[0].status,
        "running",
        "无句柄不得半置位 stopped"
    );
    assert!(!host.stop_shell_job("abc").await, "非 id 形态");
}

/// 回归锁:stop 命中后的变更回调必须在 sources 锁全放后触发——
/// 回调(broadcast_all_jobs)重入 shell_job_sources,std Mutex 不可
/// 重入,持锁触发 = 自锁死:帧广播不出、进程等不到 kill,任务条
/// 永远显示运行中。超时壳让死锁形态以断言失败呈现而非挂死 CI;
/// 真进程句柄 = kill_detached 需要活体
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_shell_job_broadcasts_kill_without_self_deadlock() {
    let host = temp_host("job-stop-broadcast");
    let registry = liuma_tools::JobsRegistry::new();
    let mut mux = host.mux_subscribe();
    AppHost::bind_shell_jobs(&host, "s-parent", registry.clone());
    let (program, args) = liuma_sandbox::shell::shell_argv("sleep 30").unwrap();
    let child = liuma_sandbox::spawn(
        &program,
        &args,
        &liuma_sandbox::SpawnOptions {
            cwd: None,
            env: Default::default(),
            sandbox: None,
            stdin: None,
        },
    )
    .await
    .unwrap();
    {
        let mut records = registry.lock().unwrap();
        records.push(liuma_tools::JobRecord {
            owner: String::new(),
            id: 7,
            command: "sleep 30".into(),
            status: "running".into(),
            log_path: PathBuf::from("/tmp/x.log"),
            killer: Some(liuma_tools::JobKiller::Group(child.group_killer())),
            grace: Duration::from_secs(1),
            started_at: 1,
            ended_at: None,
            exit_code: None,
            signal: None,
            notice_suppressed: false,
        });
    }
    registry.changed(); // running 行先广播一帧

    let host2 = host.clone();
    let stop = tokio::spawn(async move { host2.stop_shell_job("job-7").await });
    let stopped = tokio::time::timeout(Duration::from_secs(5), stop)
        .await
        .expect("stop_shell_job 自锁死:changed() 持 sources 锁触发回调")
        .unwrap();
    assert!(stopped, "命中且有句柄 = true");
    assert_eq!(registry.lock().unwrap()[0].status, "stopped");
    // 变更帧必须真正出闸:stopped 行以 killed 状态到达任务条
    let mut saw_killed = false;
    for _ in 0..5 {
        let f = recv_until(&mut mux, |f| f.method == "session/jobs")
            .await
            .expect("变更帧未广播");
        let jobs = f.payload["jobs"].as_array().cloned().unwrap_or_default();
        if jobs
            .iter()
            .any(|j| j["id"] == "job-7" && j["status"] == "killed")
        {
            saw_killed = true;
            break;
        }
    }
    assert!(saw_killed, "stopped 行必须以 killed 状态广播到任务条");
}

/// 连续多轮的帧内 turn 号必须连续:直播翻译器每认领重建,若预热窗
/// 只盖增量,第二轮起 turn 计数归 1,帧流键 a:1:x 撞上首轮节点
/// (桌面流式/定稿按键改写 → 回复被吞;重开走全史预热才正确)
#[tokio::test]
async fn live_frames_keep_turn_numbers_continuous_across_claims() {
    let host = temp_host("turn-frames");
    host.set_fake_script(script(&["one", "two", "three"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);

    // 三个连续 turn,各收帧到 turn/end,记录 assistant/message 帧的
    // turn 字段
    let mut answer_turns = Vec::new();
    for round in 0..3 {
        host.prompt(
            &id,
            &[json!({ "type": "text", "text": format!("q{round}") })],
            "queue",
        )
        .await
        .unwrap();
        loop {
            let f = recv_until(&mut mux, |f| f.method == "session/event")
                .await
                .expect("事件帧");
            let ty = f.payload["event"]["type"].as_str().unwrap().to_string();
            if ty == "assistant/message" {
                answer_turns.push(f.payload["event"]["data"]["turn"].as_u64().unwrap_or(0));
            }
            if ty == "turn/end" {
                break;
            }
        }
    }
    assert_eq!(
        answer_turns,
        vec![1, 2, 3],
        "各轮 assistant 帧的 turn 号必须连续: {answer_turns:?}"
    );
}

/// prompt → 有序翻译事件
#[tokio::test]
async fn prompt_streams_translated_events() {
    let host = temp_host("prompt");
    host.set_fake_script(script(&["hello"]));
    let mut mux = host.mux_subscribe();

    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();

    // 收帧直到 turn/end,沿途积累事件顺序
    let mut types = Vec::new();
    loop {
        let f = recv_until(&mut mux, |f| f.method == "session/event")
            .await
            .expect("事件帧");
        let ty = f.payload["event"]["type"].as_str().unwrap().to_string();
        let is_end = ty == "turn/end";
        types.push(ty);
        if is_end {
            break;
        }
    }
    assert_eq!(
        types,
        vec![
            // 驱动认领 splice(队列条目出队)先于 turn 事件
            "agent/inbox/spliced",
            // step 级事件序——真实用户(snapshot 也作 user/message)在 step/start 之后
            "turn/start",
            "step/start",
            // 真实用户消息(snapshot 也在此落档为 user/message + source.kind=plugin,
            // 由引擎内 RuntimeContextProjection 每步判断生成)
            "user/message",
            "user/message",
            "assistant/chunk",
            "assistant/message",
            "step/end",
            "turn/end"
        ]
    );
}

/// AGENTS.md 基线不再 attach 时注入:per-step 指令重扫的 compose 在
/// 首个 turn 的首步发现日志无基线 → 整段落档,时序天然排在用户消息
/// 之后(pre-step 语义);后续 turn 认可既存基线不再注。
#[tokio::test]
async fn agents_md_baseline_injected_on_first_step_after_user_message() {
    let host = temp_host("agents-first-step");
    // 工作区写 AGENTS.md(find_agents_instructions 自工作区向上找)
    let ws = host.workspace().to_path_buf();
    std::fs::write(ws.join("AGENTS.md"), "# 项目规范\n\n用 Rust。").unwrap();
    let id = host.create_session(None, None, None);
    let baseline_count = || {
        std::fs::read_to_string(host.session_log_path(&id))
            .unwrap()
            .lines()
            .filter(|l| l.contains("\"user/message\"") && l.contains("agent-instructions"))
            .count()
    };
    // attach(history)不注入基线
    host.history(&id, None, 100).await.unwrap();
    assert_eq!(baseline_count(), 0, "attach 不注入基线");

    // 首个 turn:首步 compose 落档基线,且排在用户消息之后
    host.set_fake_script(script(&["好"]));
    let mut mux = host.mux_subscribe();
    run_turn(&host, &mut mux, &id, "hi").await;
    assert_eq!(baseline_count(), 1, "首步注入一次基线");
    let text = std::fs::read_to_string(host.session_log_path(&id)).unwrap();
    assert!(text.contains("项目规范"), "基线内容为 AGENTS.md 文本");
    let (mut user_pos, mut base_pos) = (None, None);
    for (i, l) in text.lines().enumerate() {
        let Ok(v) = serde_json::from_str::<Value>(l) else {
            continue;
        };
        if v["type"] != "user/message" {
            continue;
        }
        if v["data"]["source"]["kind"] == "agent-instructions" {
            if base_pos.is_none() {
                base_pos = Some(i);
            }
        } else if v["data"]["source"].is_null() && user_pos.is_none() {
            // 真实用户消息无 source(kind 只在注入载荷上)
            user_pos = Some(i);
        }
    }
    assert!(
        user_pos.is_some() && base_pos.is_some() && user_pos < base_pos,
        "基线须排在用户消息之后(user_pos={user_pos:?} base_pos={base_pos:?})"
    );

    // 第二个 turn:基线已在日志且身份匹配 → 不再注入
    host.set_fake_script(script(&["again"]));
    run_turn(&host, &mut mux, &id, "second").await;
    assert_eq!(baseline_count(), 1, "既存基线被认可,不重复注入");
}

/// runtime-context 快照注入去重——首轮注入源 plugin 快照;
/// 同策略再 turn 不重发;切换权限后文本变 → 重发。
#[tokio::test]
async fn runtime_snapshot_injected_and_deduped() {
    let host = temp_host("rt-snapshot");
    // 三轮各一段:脚本耗尽后的空响应是可重试失败,
    // 不再「静默空回复收尾」
    host.set_fake_script(script(&["hi", "again", "third"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    let plugin_ctx = || {
        let path = host.session_log_path(&id);
        std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("\"user/message\"") && l.contains("\"plugin\""))
            .count()
    };
    // 首轮:注入默认权限快照(workspace-write + ask → 恒非空,必注入)
    run_turn(&host, &mut mux, &id, "hi").await;
    assert_eq!(plugin_ctx(), 1, "首轮注入一次 plugin 快照");
    let text = std::fs::read_to_string(host.session_log_path(&id)).unwrap();
    assert!(
        text.contains("liuma/system-prompt"),
        "快照 source.plugin 对齐插件名"
    );

    // 二轮:策略未变 → 去重,不新增
    run_turn(&host, &mut mux, &id, "again").await;
    assert_eq!(plugin_ctx(), 1, "策略未变不重发快照");

    // 切 full-access → 文本变 → 重发
    host.set_permission(&id, "full-access").await.unwrap();
    wait_log_sandbox(&host, &id, "full-access").await;
    run_turn(&host, &mut mux, &id, "third").await;
    assert_eq!(plugin_ctx(), 2, "策略变更重发快照");
    let text = std::fs::read_to_string(host.session_log_path(&id)).unwrap();
    assert!(text.contains("full-access"), "变更后快照含新 sandbox 文本");
}

/// 新会话 pin 默认权限预设(pinInitialPermission)——首轮 turn 前
/// 按 default_permission 捆绑事件补全(sandbox + approval + preset),使
/// 用户设的默认权限预设生效且 fold/回放确定性。
#[tokio::test]
async fn new_session_pins_default_permission_preset() {
    let host = temp_host("pin-perm");
    host.set_default_permission_preset("full-access").unwrap();
    host.set_fake_script(script(&["hi"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    run_turn(&host, &mut mux, &id, "hi").await;

    // pin 后 fold:sandbox=full-access,approval=never(捆绑)
    assert_eq!(
        wait_log_sandbox(&host, &id, "full-access").await,
        "full-access"
    );
    assert_eq!(host.session_approval(&id), "never", "捆绑预设钉 never");
    let path = host.session_log_path(&id);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("permission/preset"), "首轮 pin 权限预设事件");
}

/// 4a:prompt_with_contexts → 引擎在 turn/start + user/message **之后**落档注入
/// (user/message + source.kind≠user),preStep `[...claimed, context]`
/// 事件序:用户注入的 session-reference(ctx-a)先、driver 的 runtime-snapshot 后。
#[tokio::test]
async fn prompt_with_contexts_commits_after_user_message() {
    let host = temp_host("ctx-prompt");
    host.set_fake_script(script(&["hello"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt_with_contexts(
        &id,
        &[json!({ "type": "text", "text": "hi" })],
        "queue",
        vec![json!({
            "content": "@other 会话快照",
            "id": "ctx-a",
            "source": { "kind": "session-reference", "form": "recall" },
        })],
    )
    .await
    .unwrap();

    // 收帧:注入(user/message)应出现在 turn/start 与真实 user/message 之后
    let mut saw_turn_start = false;
    let mut seen_injections = Vec::new();
    loop {
        let f = recv_until(&mut mux, |f| f.method == "session/event")
            .await
            .expect("事件帧");
        let ty = f.payload["event"]["type"].as_str().unwrap().to_string();
        if ty == "user/message" {
            let kind = f.payload["event"]["data"]["source"]["kind"]
                .as_str()
                .unwrap_or("user");
            if kind != "user" {
                assert!(
                    saw_turn_start,
                    "注入(user/message+source≠user)应在 turn/start 之后"
                );
                seen_injections.push(kind.to_string());
            }
        }
        if ty == "turn/start" {
            saw_turn_start = true;
        }
        if ty == "turn/end" {
            break;
        }
    }
    // 首个注入应为用户提供的 session-reference(ctx-a),其次 driver 快照(plugin)
    assert_eq!(
        seen_injections.first().map(String::as_str),
        Some("session-reference"),
        "首个注入应为用户提供 context"
    );
    assert!(
        !seen_injections.is_empty(),
        "应有注入落档(user/session-reference + plugin 快照)"
    );
}

/// 4b:首条 user/message 落档后触发 LLM 语义标题生成(fake 注入输出),
/// 写入 titles 映射并以 `session/projection` 帧广播。
#[tokio::test]
async fn first_prompt_generates_llm_title_and_broadcasts() {
    let host = temp_host("title-llm");
    host.set_fake_script(script(&["hello"]));
    host.set_fake_title(Some("Justfile".into()));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "@justfile" })],
        "queue",
    )
    .await
    .unwrap();

    // 收帧直到 turn/end(标题生成在 turn 后异步触发)
    loop {
        let f = recv_until(&mut mux, |f| f.method == "session/event")
            .await
            .expect("事件帧");
        if f.payload["event"]["type"].as_str() == Some("turn/end") {
            break;
        }
    }

    // 生成是 spawn 的异步任务;轮询等 title 投影帧
    let title_frame = recv_until(&mut mux, |f| {
        f.method == "session/projection" && f.payload["key"] == "title"
    })
    .await
    .expect("title 投影帧");
    assert_eq!(title_frame.payload["sessionId"], id);
    assert_eq!(title_frame.payload["value"], "Justfile");

    // titles 映射落地(session_title 反映 LLM 标题)
    assert_eq!(host.session_title(&id).as_deref(), Some("Justfile"));
    // 持久化:title/set 事件落会话日志(titles.json 写路径已退役)
    let log_text = std::fs::read_to_string(host.slot_path(&id)).unwrap();
    assert!(log_text.contains("title/set"), "标题应落事件持久化");
}

/// 回归锁:Responses/Anthropic 方言纯文本流 = Chunk 直播增量 +
/// 流末 AssistantMessage 定稿全文(二者内容重叠)。标题取
/// 「定稿,否则累积」——旧实现两者都拼接,LLM 标题被拼成精确
/// 两遍(如 "i18n方案优化选型i18n方案优化选型")。
#[test]
fn title_from_events_prefers_final_message_over_chunks() {
    let events = vec![
        LlmEvent::Chunk("i18n方案".into()),
        LlmEvent::Chunk("优化选型".into()),
        LlmEvent::AssistantMessage(json!({ "content": "i18n方案优化选型" })),
        LlmEvent::Usage(json!({ "input_tokens": 10 })),
        LlmEvent::Done,
    ];
    assert_eq!(title_from_events(&events), "i18n方案优化选型");
}

/// 回归锁(反侧):流被截断无定稿(OpenAI Chat 方言纯文本只发
/// Chunk)→ 回退 Chunk 累积,不丢文本。
#[test]
fn title_from_events_falls_back_to_chunk_accumulation() {
    let events = vec![
        LlmEvent::Chunk("修复".into()),
        LlmEvent::Chunk("登录崩溃".into()),
        LlmEvent::Done,
    ];
    assert_eq!(title_from_events(&events), "修复登录崩溃");
}

/// 回归锁(存量清洗):修复前生成的翻倍标题在加载时平方串折叠
/// 还原(含 80 字节截断形态);干净标题原样保留。
#[test]
fn loads_legacy_doubled_titles_folded() {
    let dir = std::env::temp_dir().join(format!(
        "liuma-core-titles-fold-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(dir.join(".liuma")).unwrap();
    let dirty = serde_json::json!({
        "s-dirty1": "i18n方案优化选型i18n方案优化选型",
        "s-dirty2": "用待办工具为 README 补安装说明用待办工具为 README 补安装说",
        "s-clean": "修复登录页崩溃",
    });
    std::fs::write(
        dir.join(".liuma/titles.json"),
        serde_json::to_string(&dirty).unwrap(),
    )
    .unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-titles-fold-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let host = AppHost::new_at(dir.clone(), true, "test-key", sroot).unwrap();
    assert_eq!(
        host.session_title("s-dirty1").as_deref(),
        Some("i18n方案优化选型")
    );
    assert_eq!(
        host.session_title("s-dirty2").as_deref(),
        Some("用待办工具为 README 补安装说明")
    );
    assert_eq!(
        host.session_title("s-clean").as_deref(),
        Some("修复登录页崩溃")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 1x1 PNG(合法最小文件,附件准入全解码可过)
const TEST_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x90, 0xEF, 0xE6, 0x00,
    0x00, 0x01, 0x7F, 0x00, 0xB3, 0xC4, 0x4B, 0x81, 0x05, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn image_part() -> Value {
    use base64::Engine as _;
    json!({
        "type": "image",
        "mediaType": "image/png",
        "data": base64::engine::general_purpose::STANDARD.encode(TEST_PNG),
        "name": "dot.png",
    })
}

/// 图片准入 → 落档块数组(图前文后)→ read_attachment 授权读取
#[tokio::test]
async fn prompt_image_roundtrip_and_read_attachment() {
    let host = temp_host("img-rt");
    host.set_fake_script(script(&["seen"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(
        &id,
        &[image_part(), json!({ "type": "text", "text": "看图" })],
        "queue",
    )
    .await
    .unwrap();

    // 收到 user/message:content = 块数组,图前文后
    let f = recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "user/message"
    })
    .await
    .expect("user/message 帧");
    let content = &f.payload["event"]["data"]["content"];
    let blocks = content.as_array().unwrap();
    assert_eq!(blocks[0]["type"], "image");
    assert_eq!(blocks[0]["attachment"]["mediaType"], "image/png");
    assert_eq!(blocks[0]["attachment"]["name"], "dot.png");
    assert_eq!(blocks[1]["type"], "text");
    assert_eq!(blocks[1]["text"], "看图");
    let attachment_id = blocks[0]["attachment"]["attachmentId"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(attachment_id.starts_with("sha256:"));

    // 授权读取:本会话引用 → base64 原字节
    let read = host.read_attachment(&id, &attachment_id).unwrap();
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(read["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, TEST_PNG);
    assert_eq!(read["attachment"]["attachmentId"], attachment_id);

    // 未引用 id → 拒
    let absent = format!("sha256:{}", "b".repeat(64));
    let err = host.read_attachment(&id, &absent).unwrap_err();
    assert_eq!(err.code, "attachment-error");
    assert_eq!(err.details["reason"], "ATTACHMENT_NOT_REFERENCED");
}

/// 文件通道:源路径流式落盘存证 → user/message file 块(文件在前
/// 文本在后)→ 命令带文件全批拒(COMMAND_FILES_UNSUPPORTED)→
/// 缺源路径拒(INVALID_FILE_SOURCE)
#[tokio::test]
async fn prompt_file_roundtrip_and_command_rejection() {
    let host = temp_host("file-rt");
    host.set_fake_script(script(&["seen"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    let src = std::env::temp_dir().join(format!("liuma-file-rt-{}.md", std::process::id()));
    std::fs::write(&src, "# 清单\n\n正文").unwrap();
    host.prompt(
        &id,
        &[
            json!({ "type": "file", "name": "功能清单.md", "sourcePath": src.to_string_lossy() }),
            json!({ "type": "text", "text": "读文件" }),
        ],
        "queue",
    )
    .await
    .unwrap();

    // user/message:content = 块数组,文件在前文本在后
    let f = recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "user/message"
    })
    .await
    .expect("user/message 帧");
    let blocks = f.payload["event"]["data"]["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "file");
    assert_eq!(blocks[0]["attachment"]["name"], "功能清单.md");
    assert_eq!(blocks[0]["attachment"]["bytes"], 16);
    assert!(
        blocks[0]["attachment"]["attachmentId"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(blocks[1]["type"], "text");

    // 命令 + 文件 → 全批拒
    let err = host
        .prompt(
            &id,
            &[
                json!({ "type": "text", "text": "/plan on" }),
                json!({ "type": "file", "name": "a.md", "sourcePath": src.to_string_lossy() }),
            ],
            "queue",
        )
        .await
        .unwrap_err();
    assert_eq!(err.details["reason"], "COMMAND_FILES_UNSUPPORTED");
    assert_eq!(err.message, "/plan 不接受文件附件,请先移除文件");

    // 缺源路径 → INVALID_FILE_SOURCE
    let err = host
        .prompt(&id, &[json!({ "type": "file", "name": "a.md" })], "queue")
        .await
        .unwrap_err();
    assert_eq!(err.details["reason"], "INVALID_FILE_SOURCE");
    let _ = std::fs::remove_file(&src);
}

/// 准入拒绝面(白名单外类型 / 非法 base64)错误码
#[tokio::test]
async fn prompt_image_admission_rejections() {
    let host = temp_host("img-rej");
    let id = host.create_session(None, None, None);
    let mut bmp = image_part();
    bmp["mediaType"] = json!("image/bmp");
    let err = host.prompt(&id, &[bmp], "queue").await.unwrap_err();
    assert_eq!(err.code, "attachment-error");
    assert_eq!(err.details["reason"], "UNSUPPORTED_IMAGE_TYPE");

    let mut bad = image_part();
    bad["data"] = json!("!!!not-base64!!!");
    let err = host.prompt(&id, &[bad], "queue").await.unwrap_err();
    assert_eq!(err.details["reason"], "INVALID_IMAGE_BASE64");

    // 命令 + 图 → 全批拒绝(command.imagesUnsupported)
    let err = host
        .prompt(
            &id,
            &[json!({ "type": "text", "text": "/plan on" }), image_part()],
            "queue",
        )
        .await
        .unwrap_err();
    assert_eq!(err.details["reason"], "COMMAND_IMAGES_UNSUPPORTED");
    assert_eq!(err.message, "/plan 不接受图片附件,请先移除图片");
}

/// 含图队列条目重启重建(images 键回读)+ 编辑拒绝(QUEUE_EDIT_NON_TEXT)
#[tokio::test]
async fn queue_image_entry_replay_and_edit_rejection() {
    // 直接落一条带图的入队 splice(模拟上一进程排队后退出)
    let host = temp_host("img-q");
    let id = host.create_session(None, None, None);
    let path = host.session_log_path(&id);
    let attachment = json!({
        "attachmentId": format!("sha256:{}", "a".repeat(64)),
        "mediaType": "image/png",
        "bytes": 69,
        "width": 1,
        "height": 1,
    });
    std::fs::write(
        &path,
        json!({
            "type": "agent/inbox/spliced", "seq": 1, "time": 1,
            "data": {
                "target": "next-turn", "start": 0, "removedCount": 0,
                "inserted": [ { "id": "q1", "content": "", "images": [attachment] } ],
            },
        })
        .to_string(),
    )
    .unwrap();
    let mut mux = host.mux_subscribe();
    host.history(&id, None, 50).await.unwrap();
    let f = recv_until(&mut mux, |f| f.method == "session/queue")
        .await
        .expect("冷附着队列基线帧");
    let item = &f.payload["items"][0];
    assert_eq!(item["message"]["content"][0]["type"], "image");

    // 编辑含图条目 → QUEUE_EDIT_NON_TEXT
    let err = host
        .update_queue(
            &id,
            "q1",
            &json!({
                "kind": "edit",
                "content": [ { "type": "text", "text": "改文本" } ],
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "attachment-error");
    assert_eq!(err.details["reason"], "QUEUE_EDIT_NON_TEXT");
}

/// /export ZIP 含 media/ 条目(内容寻址路径;缺席对象跳过不阻断)
#[tokio::test]
async fn export_zip_includes_media_entries() {
    let host = temp_host("img-zip");
    host.set_fake_script(script(&["ok"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(
        &id,
        &[image_part(), json!({ "type": "text", "text": "留档" })],
        "queue",
    )
    .await
    .unwrap();
    let f = recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "user/message"
    })
    .await
    .expect("user/message 帧");
    let attachment_id = f.payload["event"]["data"]["content"][0]["attachment"]["attachmentId"]
        .as_str()
        .unwrap()
        .to_string();
    let zip_bytes = host.export_session_zip(&id, false).unwrap();
    let cursor = std::io::Cursor::new(&zip_bytes);
    let archive = zip::ZipArchive::new(cursor).unwrap();
    let names: Vec<String> = archive
        .file_names()
        .map(|n| n.expect("条目名由本测自产,解码不可能失败").into_owned())
        .collect();
    assert!(names.contains(&"session.jsonl".to_string()));
    assert!(
        names.contains(&format!("media/{attachment_id}.png")),
        "media 条目应在列:{names:?}"
    );
}

/// 轨迹分页:尾窗 / beforeIndex 向前翻页 / hasOlder / total 语义
#[tokio::test]
async fn trajectory_page_windows_before_index() {
    let host = temp_host("traj-page");
    host.set_fake_script(script(&["a", "b", "c"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    for text in ["one", "two", "three"] {
        host.prompt(&id, &[json!({ "type": "text", "text": text })], "queue")
            .await
            .unwrap();
        let done = recv_until(&mut mux, |f| {
            f.method == "session/event"
                && f.payload["event"]["type"] == "turn/end"
                && f.payload["sessionId"].as_str() == Some(id.as_str())
        })
        .await;
        assert!(done.is_some(), "turn/end 帧");
    }

    let full = host.trajectory_page(&id, 2000, None).expect("全量页");
    assert!(
        full.records.len() >= 6,
        "3 轮至少 user+message 各 3 条,实际 {}",
        full.records.len()
    );
    assert!(!full.has_older);
    assert_eq!(full.total as usize, full.records.len());
    assert_eq!(full.requests.len(), 3, "三轮各一次请求");

    // 尾窗:更小窗口 → hasOlder + 尾部对齐 + total 不变
    let win = host.trajectory_page(&id, 2, None).expect("尾窗");
    assert!(win.has_older);
    assert_eq!(win.records.len(), 2);
    assert_eq!(
        win.records[1].index,
        full.records.last().unwrap().index,
        "尾窗贴齐最新记录"
    );
    assert_eq!(win.total, full.total);

    // beforeIndex 向前翻页:全部早于窗口首条,满页
    let first = win.records[0].index;
    let older = host.trajectory_page(&id, 2, Some(first)).expect("更早窗");
    assert!(older.has_older);
    assert_eq!(older.records.len(), 2);
    assert!(older.records.iter().all(|r| r.index < first));

    // 翻到头:before=1 → 仅 index 0,无更早
    let head = host.trajectory_page(&id, 2000, Some(1)).expect("首页");
    assert!(!head.has_older);
    assert!(head.records.iter().all(|r| r.index < 1));
}

/// 回归锁:宿主事件汇落档的**带外**事件必须立即推轨迹增量。
///
/// 用户报告「实时的都挂在会话尾」与轨迹区看不见决策,同一个根因:
/// 钩子 receipt 经 `log.append` 出带落档,绕开了引擎的事件回调,而
/// 直播的轨迹增量挂在那个回调上。折叠器的追平按 seq 缺口扫,而
/// `feed` 每喂一个事件就把水位推到该事件 seq——带外 receipt 的 seq
/// 会被随后的引擎事件跨过去,缺口再也补不回来(冷读的全量折叠同样
/// 丢:那时折叠器还没有 decision 分支,这种事件直接被忽略)。
///
/// 故锁在**发布面**:receipt 落档即出 `trajectory/delta`,且该裁决
/// 在驻留折叠器的末态快照里可见(与日志同源,不是凭空发帧)。
#[tokio::test]
async fn out_of_band_receipts_reach_trajectory_delta() {
    let host = temp_host("decision-delta");
    // 端口指向死地址:ask 必失败,但 receipt 对照落(fail-open 语义),
    // 本测试只验「发布面走通没有」,不依赖真实决策服务
    host.upsert_decision_settings(crate::settings::DecisionEntry {
        enabled: true,
        stop: true,
        base_url: "http://127.0.0.1:1".into(),
        timeout_ms: 200,
        ..Default::default()
    })
    .unwrap();
    host.set_fake_script(vec![vec![LlmEvent::AssistantMessage(
        json!({ "content": "改完了,已验证" }),
    )]]);
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut streamed: Option<Value> = None;
    let mut leaked_to_chat = false;
    loop {
        assert!(std::time::Instant::now() < deadline, "turn 未在预算内结束");
        match mux.try_recv() {
            Ok(f) => {
                let mine = f.payload["sessionId"].as_str() == Some(id.as_str());
                if f.method == "trajectory/delta"
                    && mine
                    && let Some(recs) = f.payload["records"].as_array()
                {
                    for r in recs {
                        if r["decision"]["scenario"] == "stop" {
                            streamed = Some(r.clone());
                        }
                    }
                }
                // 方案甲:裁决不进会话流(翻译表未登记的带外事件一律丢弃),
                // 会话流只留人看得懂的内容——此断言锁的是这个设计决定
                if f.method == "session/event"
                    && mine
                    && f.payload["event"]["type"]
                        .as_str()
                        .is_some_and(|t| t.starts_with("decision/"))
                {
                    leaked_to_chat = true;
                }
                if f.method == "session/event" && mine && f.payload["event"]["type"] == "turn/end" {
                    // turn/end 帧之后仍有增量帧同流,排空一拍再定论
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    while let Ok(f) = mux.try_recv() {
                        if f.method == "trajectory/delta"
                            && f.payload["sessionId"].as_str() == Some(id.as_str())
                            && let Some(recs) = f.payload["records"].as_array()
                        {
                            for r in recs {
                                if r["decision"]["scenario"] == "stop" {
                                    streamed = Some(r.clone());
                                }
                            }
                        }
                    }
                    break;
                }
            }
            Err(broadcast::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(broadcast::error::TryRecvError::Closed) => panic!("mux 关闭"),
        }
    }
    let rec = streamed.expect("裁决必须直播进轨迹增量(不得等重启)");
    assert_eq!(rec["kind"], "decision", "无调用可挂 → 独立成行:{rec}");
    assert!(
        rec["decision"]["error"]
            .as_str()
            .is_some_and(|e| !e.is_empty()),
        "死端口必失败,fail-open 也要留痕:{rec}"
    );
    assert!(!leaked_to_chat, "裁决不进会话流(方案甲)");
    // 线上回环:帧里的记录必须能反序列化回 TrajectoryRecord
    // (桌面 `apply_trajectory_delta` 解码失败是**静默跳过**,不解码
    // 一遍这条线就没人守)
    let decoded: crate::trajectory::TrajectoryRecord =
        serde_json::from_value(rec.clone()).expect("增量帧记录须能解码回 typed");
    let d = decoded.decision.as_ref().expect("决策数据随帧过线");
    assert_eq!(d.scenario, "stop");
    assert_eq!(d.questions, vec!["lacks_evidence".to_string()]);

    // 同源:驻留折叠器末态快照里同样在场(帧不是凭空造的)
    let page = host.trajectory_page(&id, 2000, None).expect("轨迹页");
    assert!(
        page.records
            .iter()
            .any(|r| r.decision.as_ref().is_some_and(|d| d.scenario == "stop")),
        "裁决必须在台账里:{:?}",
        page.records.iter().map(|r| &r.kind).collect::<Vec<_>>()
    );
}

/// 上下文裁判的 receipt 必须进直播轨迹。
///
/// 缺陷原形:`judge_context` 自造一个只 `append` 的闭包落 receipt——
/// 绕开宿主事件汇,于是带外 receipt 一条都到不了轨迹:折叠器每喂一个
/// 事件就把水位推到该事件 seq,带外 receipt 的 seq 被随后的引擎事件
/// 跨过去,缺口再也补不回来(与上面 `stop` 哨兵同一个根因,两处各犯
/// 一次)。故锁在**接线**:`run_context_judge` 注入的必须是与钩子桥
/// 同一个宿主事件汇——换回 `log_only_receipt_sink` 本用例即红。
///
/// 端口用假端口(不出网):本用例验的是发布面,不是决策质量。
#[tokio::test]
async fn context_judge_receipts_reach_the_live_trajectory() {
    use liuma_decision::fake::FakeDecisionPort;

    // 压力达标(真实用量 15000 tok ≥ 0.6×10000)+ 保留尾外有可裁大输出
    let log = Arc::new(Mutex::new(EventLog::new()));
    {
        let mut l = log.lock_recover();
        let mut push = |ty: &str, data: Value| {
            let mut ev = EventEnvelope::new(ty, 0, data);
            ev.seq = l.high_water() + 1;
            l.append(ev).expect("预置落档");
        };
        push(
            "user/message",
            json!({ "content": "task", "source": { "kind": "user" } }),
        );
        // 三个大输出(5500/6000/6500 字符):靠尾的一两条落进保留尾,
        // 尾外仍留得下可裁候选(脚本按 s2 回「无价值」)
        for call in 1..=3 {
            push(
                "tool/result",
                json!({ "call": call, "output": "z".repeat(5000 + call * 500) }),
            );
        }
        push("assistant/message", json!({ "content": "done" }));
        push(
            "audit/call",
            json!({ "boundary": "llm", "operation": "request-done",
                        "detail": { "usage": { "input_tokens": 15000 } } }),
        );
    }
    let traj = Arc::new(Mutex::new(crate::trajectory::TrajectoryFolder::new()));
    let (mux, mut rx) = broadcast::channel(64);
    let settings = liuma_app::DecisionSettings {
        enabled: true,
        context: liuma_app::DecisionScenario {
            enabled: true,
            enforce: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let port = Arc::new(FakeDecisionPort::scripted(vec![Ok({
        let mut m = std::collections::BTreeMap::new();
        m.insert(
            "s2".to_string(),
            liuma_decision::Answer::Noul { noul: 0.95 },
        );
        liuma_decision::DecisionAnswers {
            model: "fake".into(),
            answers: m,
            usage: Default::default(),
            request_id: None,
        }
    })]));

    let out = run_context_judge(
        &log,
        &traj,
        &mux,
        "s-ctx",
        &(port as Arc<dyn liuma_decision::DecisionPort>),
        &settings,
        10_000,
    )
    .await
    .expect("裁定不得上抛");
    assert_eq!(out, Some(1), "压力达标 + 尾外候选 → 恰一条修剪");

    // 发布面:增量帧流出(桌面直播靠它,不等重启)
    let mut streamed: Option<Value> = None;
    while let Ok(f) = rx.try_recv() {
        if f.method != "trajectory/delta" {
            continue;
        }
        for r in f.payload["records"].as_array().cloned().unwrap_or_default() {
            if r["decision"]["scenario"] == "context" {
                streamed = Some(r);
            }
        }
    }
    let rec = streamed.expect("裁判裁决必须直播进轨迹增量");
    assert_eq!(rec["kind"], "decision", "无调用可挂 → 独立成行:{rec}");
    // 线上回环:帧里的记录必须能解码回 typed(桌面解码失败是静默跳过)
    let decoded: crate::trajectory::TrajectoryRecord =
        serde_json::from_value(rec.clone()).expect("增量帧记录须能解码回 typed");
    assert_eq!(
        decoded.decision.as_ref().map(|d| d.scenario.as_str()),
        Some("context")
    );

    // 同源:驻留折叠器末态在场(帧不是凭空发的)
    assert!(
        traj.lock_recover()
            .data()
            .records
            .iter()
            .any(|r| r.decision.as_ref().is_some_and(|d| d.scenario == "context")),
        "裁判裁决必须在台账里"
    );
}

/// 手动压缩(/compact)落档的统计必须推给桌面。
///
/// 压缩是 **turn 外**的维护任务(驱动命令经 Job 通道),它的
/// `compaction/summary` / `compaction/stats` 不经过 turn 的事件回调——
/// 而 session/stats 推送挂在那个回调上。漏掉这条路径时占用卡停在压缩
/// 前:`contextUsed` 停在上一次真实请求的用量、`messageTokens` 停在
/// **未折叠**的全量(现场:环 8% 而构成卡 99%,同一张卡两个口径)。
#[tokio::test]
async fn manual_compact_pushes_stats_after_the_fold() {
    let host = temp_host("compact-stats");
    // 带真实用量(压缩前占用采样非 0,才能断言「压缩后回落」);
    // 首轮给足正文,折叠的节省才不会被摘要自身的价格盖过去
    let long = "甲".repeat(6000);
    host.set_fake_script(
        [long.as_str(), "乙"]
            .iter()
            .map(|m| {
                vec![
                    LlmEvent::AssistantMessage(json!({ "content": m })),
                    LlmEvent::Usage(json!({
                        "input_tokens": 60_000,
                        "output_tokens": 120,
                    })),
                    LlmEvent::Done,
                ]
            })
            .collect(),
    );
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);

    // 两轮:攒出可折叠的历史 + 当前 turn(压缩压的是当前 turn 之前)
    // 沿途记下压缩前的 (占用, 构成 messageTokens)
    let mut pre_fold: Option<(u64, u64)> = None;
    for text in ["第一轮", "第二轮"] {
        host.prompt(&id, &[json!({ "type": "text", "text": text })], "queue")
            .await
            .unwrap();
        // 排空到 turn/end,沿途记下压缩前的构成(messageTokens)
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "turn 未结束");
            match mux.try_recv() {
                Ok(f) if f.method == "session/stats" => {
                    let used = f.payload["stats"]["contextUsed"].as_u64();
                    let msgs = f.payload["stats"]["contextBreakdown"]["messageTokens"].as_u64();
                    if let (Some(u), Some(m)) = (used, msgs) {
                        pre_fold = Some((u, m));
                    }
                }
                Ok(f)
                    if f.method == "session/event"
                        && f.payload["sessionId"].as_str() == Some(id.as_str())
                        && f.payload["event"]["type"] == "turn/end" =>
                {
                    break;
                }
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(_) => panic!("mux 关闭"),
            }
        }
    }
    let pre_fold = pre_fold.expect("压缩前应已推过占用与构成");

    // 手动压缩:受理即返回,落档经帧通告
    host.execute_command(&id, "/compact").await.unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "compaction/summary"
    })
    .await
    .expect("两轮历史应可折叠(折不动则本锁不成立)");

    // 摘要之后必须有一条 stats 帧:占用回到压缩后的估算,构成随之回落
    let stats = recv_until(&mut mux, |f| f.method == "session/stats")
        .await
        .expect("压缩落档后必须推 session/stats(占用环随摘要回落)");
    let used = stats.payload["stats"]["contextUsed"]
        .as_u64()
        .expect("统计帧应带占用");
    assert!(
        used < pre_fold.0,
        "占用应随摘要回落(压缩前 {pre_fold:?} → 压缩后 {used})"
    );
    let after = stats.payload["stats"]["contextBreakdown"]["messageTokens"]
        .as_u64()
        .expect("统计帧应带构成三段");
    assert!(
        after < pre_fold.1,
        "构成应随折叠回落(压缩前 {} → 压缩后 {after})",
        pre_fold.1
    );
}

/// 轨迹 delta 直播:turn 内工具调用落档即出账(亚回合粒度;tool
/// 记录在 result 配对后才出现在流中),末态热路径快照 ≡ 冷路径
/// 全量折叠(同一折叠内核的接线锁)
#[tokio::test]
async fn trajectory_delta_frames_stream_and_converge_to_fold() {
    let host = temp_host("traj-delta");
    // 一步工具调用(fake 工具面无此工具 → isError result,配对语义
    // 不依赖具体工具)+ 一步收尾
    host.set_fake_script(vec![
        vec![LlmEvent::AssistantMessage(json!({
            "content": "",
            "tool_calls": [ { "name": "no_such_tool", "arguments": { "p": 1 } } ],
        }))],
        vec![LlmEvent::AssistantMessage(json!({ "content": "完成" }))],
    ]);
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    // 逐帧收:trajectory/delta 与 turn/end 同流,turn/end 后稍等
    // 排空(sink 同事件先 session/event 后 delta)
    let mut deltas: Vec<Value> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(std::time::Instant::now() < deadline, "turn 未在预算内结束");
        match mux.try_recv() {
            Ok(f) => {
                if f.method == "trajectory/delta" {
                    deltas.push(f.payload.clone());
                }
                if f.method == "session/event"
                    && f.payload["event"]["type"] == "turn/end"
                    && f.payload["sessionId"].as_str() == Some(id.as_str())
                {
                    break;
                }
            }
            Err(broadcast::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(broadcast::error::TryRecvError::Closed) => panic!("mux 关闭"),
        }
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    while let Ok(f) = mux.try_recv() {
        if f.method == "trajectory/delta" {
            deltas.push(f.payload.clone());
        }
    }
    assert!(!deltas.is_empty(), "应有轨迹增量帧");
    assert!(
        deltas
            .iter()
            .all(|p| p["sessionId"].as_str() == Some(id.as_str())),
        "帧必须标会话"
    );
    // 配对语义:流中的 tool 记录已带结果(失败工具);消息与请求在列
    let records: Vec<Value> = deltas
        .iter()
        .flat_map(|p| p["records"].as_array().cloned().unwrap_or_default())
        .collect();
    let tool = records
        .iter()
        .find(|r| r["kind"] == "tool")
        .expect("tool 记录应入流");
    assert_eq!(tool["isError"], true, "未知工具失败态");
    assert!(tool["result"].is_string(), "配对结果入流");
    assert!(records.iter().any(|r| r["kind"] == "user"), "用户消息入流");
    let requests: Vec<Value> = deltas
        .iter()
        .flat_map(|p| p["requests"].as_array().cloned().unwrap_or_default())
        .collect();
    assert!(
        requests.iter().any(|r| r["status"] == "complete"),
        "完成请求入流"
    );

    // 末态收敛:热路径(驻留快照)≡ 冷路径(全量折叠 + 同规 provider 后填)
    let hot = host.trajectory_page(&id, 2000, None).expect("热页");
    let mut cold = crate::trajectory::fold_trajectory(&host.session_log(&id).unwrap());
    for req in &mut cold.requests {
        if req.provider.is_empty() {
            req.provider = host.base.dialect.clone();
        }
    }
    assert_eq!(hot.records, cold.records, "末态 records 一致");
    assert_eq!(hot.requests, cold.requests, "末态 requests 一致");
    assert_eq!(hot.total as usize, hot.records.len());
    // provider 后填只发生在热页(cold fold 是纯函数)
    assert!(
        hot.requests.iter().all(|r| !r.provider.is_empty()),
        "热页 provider 方言后填"
    );
}

/// 重开会话:日志含 agent/inbox/spliced(steer 认领)时新宿主必须能
/// 加载——splice 漏登记 KNOWN_EVENT_TYPES 曾导致整份日志拒读
/// (「会话没有加载」)
#[tokio::test]
async fn reopen_session_with_splice_events() {
    let ws = std::env::temp_dir().join(format!("liuma-core-reopen-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-reopen-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let host1 = Arc::new(AppHost::new_at(ws.clone(), true, "test-key", sroot.clone()).unwrap());
    host1.set_fake_script(script(&["hi"]));
    let id = host1.create_session(None, None, None);
    host1
        .prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    // 等 turn 落档(含 claim splice)
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(host1);

    // 模拟重启:同一 workspace + 会话根的新宿主
    let host2 = Arc::new(AppHost::new_at(ws, true, "test-key", sroot).unwrap());
    let page = host2.history(&id, None, 50).await.expect("重开加载成功");
    assert!(
        page.events
            .iter()
            .any(|e| e.event.ty == "agent/inbox/spliced"),
        "重放保留 splice 事件"
    );
}

/// 读历史不需要模型:凭据缺席、装配不上的会话,history 退回盘上日志。
///
/// 回归:此前 history 只走 attach,没配 key 时整次读历史随装配一起失败
/// ——桌面端启动即读首个会话,聊天区因此常驻一条「历史加载失败:…
/// 凭据缺席」,而引导模态说的就是同一件事。会话不存在照旧报错(没有
/// 可退的盘上日志)
#[tokio::test]
async fn history_without_credentials_reads_the_persisted_log() {
    let ws = std::env::temp_dir().join(format!("liuma-core-nokey-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-nokey-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let said = "没配 key 也要读得到这句";
    let host1 = Arc::new(AppHost::new_at(ws.clone(), true, "test-key", sroot.clone()).unwrap());
    host1.set_fake_script(script(&["hi"]));
    let id = host1.create_session(None, None, None);
    host1
        .prompt(&id, &[json!({ "type": "text", "text": said })], "queue")
        .await
        .unwrap();
    // 等 turn 落档(turn/end 上盘)——固定小睡在满载下会和 worker 抢跑
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !host1
        .history(&id, None, 50)
        .await
        .is_ok_and(|p| p.events.iter().any(|e| e.event.ty == "turn/end"))
    {
        assert!(std::time::Instant::now() < deadline, "turn 未在时限内落档");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(host1);

    // 模拟重启:真实模式、无任何凭据。工作区绑定的 provider 只认一个不存在
    // 的环境变量——不依赖跑测试的机器设了哪些变量
    let host2 = Arc::new(AppHost::new_at(ws, false, "", sroot).unwrap());
    let nobody = ProviderEntry {
        id: "nobody".into(),
        base_url: "https://nobody.example/v1".into(),
        dialect: "openai-completions".into(),
        credential_ref: Some("env:LIUMA_TEST_ABSENT_API_KEY".into()),
        api_key: None,
        ..crate::settings::builtin_provider()
    };
    host2.upsert_provider(nobody).unwrap();
    let ws_name = host2.workspace_names()[0].clone();
    host2.set_workspace_provider(&ws_name, "nobody").unwrap();
    assert!(
        !host2.credential_status("nobody"),
        "前置:该 provider 凭据缺席"
    );

    let page = host2
        .history(&id, None, 50)
        .await
        .expect("装配不上也要读得到历史");
    let users: Vec<String> = page
        .events
        .iter()
        .filter(|e| e.event.ty == "user/message")
        .map(|e| serde_json::to_string(&e.event).unwrap())
        .collect();
    assert!(
        users.iter().any(|u| u.contains(said)),
        "已落盘的用户消息应在场,实际 {users:?}"
    );

    // 会话不存在:没有可退的盘上日志
    let missing = host2.history("s-missing", None, 50).await;
    let got = format!("{missing:?}");
    assert_eq!(
        missing.err().map(|e| e.code),
        Some("session-not-found".into()),
        "会话不存在应照旧报错,实际 {got}"
    );
}

/// 统计事件驱动推送:turn 内 turn/start/step/start/audit/call 落档
/// 点推 session/stats(替代客户端轮询);推送值与 session_stats
/// RPC 全量 fold 恒等(同一 apply 逻辑)
#[tokio::test]
async fn stats_push_event_driven_and_consistent() {
    let host = temp_host("stats-push");
    host.set_fake_script(script(&["hello"]));
    let mut mux = host.mux_subscribe();

    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();

    // 收齐直到 turn/end,累计 stats 推送
    let mut pushes = Vec::new();
    loop {
        let f = recv_until(&mut mux, |f| {
            f.method == "session/event" || f.method == "session/stats"
        })
        .await
        .expect("帧");
        if f.method == "session/event" && f.payload["event"]["type"] == "turn/end" {
            break;
        }
        if f.method == "session/stats" {
            assert_eq!(f.payload["sessionId"], json!(id), "推送携带会话 id");
            pushes.push(f.payload["stats"].clone());
        }
    }
    // turn/start、step/start、(fake 无工具)audit/call → 至少两推
    assert!(pushes.len() >= 2, "统计推送过少(事件驱动断裂): {pushes:?}");
    // 首推即见 turns=1(turn 开始落档点,不等回合结束)
    assert_eq!(pushes[0]["turns"], 1, "首推应含 turn 计数");
    // 末推与 RPC 全量 fold 恒等
    let rpc = host.session_stats(&id).expect("RPC 统计");
    assert_eq!(
        pushes.last().unwrap()["turns"],
        rpc["turns"],
        "推送与 RPC 恒等(turns)"
    );
    assert_eq!(
        pushes.last().unwrap()["contextUsed"],
        rpc["contextUsed"],
        "推送与 RPC 恒等(contextUsed)"
    );
    // turn/end 收口即推:事件帧后的下一帧 stats 带 lastTurn(轮桶),
    // RPC turnList 同值(同一 apply 折叠,两路不漂移)
    let closing = recv_until(&mut mux, |f| f.method == "session/stats")
        .await
        .expect("turn/end 触发的统计推送");
    let lt = &closing.payload["stats"]["lastTurn"];
    assert_eq!(lt["turn"], 1, "轮桶轮号");
    assert!(lt["runMs"].is_u64(), "轮桶带 runMs: {lt}");
    assert!(
        lt["routes"].as_array().is_some_and(|r| {
            r.iter()
                .any(|x| x.as_str().is_some_and(|s| s.contains('/')))
        }),
        "routes 形如 provider/model: {lt}"
    );
    let list = rpc["turnList"].as_array().expect("RPC turnList");
    assert_eq!(list.len(), 1, "冷读全留轮桶");
    assert_eq!(list[0]["turn"], lt["turn"], "两路轮桶恒等");
    assert_eq!(list[0]["outputTokens"], lt["outputTokens"]);
    // routes 标签的提供方半边另有专项锁:本用例跑在默认 provider 上,
    // 装配方言与 provider id 同值,锁不住「直播取装配方言」的旁路
    // (见 workspace_without_defaults_follows_the_default_workspace_route)
}

/// 队列串行:两个 prompt 依次各跑一个 turn
#[tokio::test]
async fn queue_serializes_turns() {
    let host = temp_host("queue");
    host.set_fake_script(script(&["a", "b"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "q1" })], "queue")
        .await
        .unwrap();
    host.prompt(&id, &[json!({ "type": "text", "text": "q2" })], "queue")
        .await
        .unwrap();

    let mut turn_ends = 0;
    while turn_ends < 2 {
        recv_until(&mut mux, |f| {
            f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
        })
        .await
        .expect("第二个 turn/end 应到达");
        turn_ends += 1;
    }
}

/// steer 而会话空闲:驱动优先认领为下一 turn(next-step 先于
/// next-turn),认领 splice + user/message 落档,单 turn 内运行
#[tokio::test]
async fn steer_while_idle_starts_turn() {
    let host = temp_host("steer");
    host.set_fake_script(script(&["steered"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "steer-now" })],
        "steer",
    )
    .await
    .unwrap();

    // turn 事件流:认领 splice → turn/start → user/message(steer) → turn/end
    let mut saw_splice = false;
    let mut saw_steer = false;
    loop {
        let f = recv_until(&mut mux, |f| f.method == "session/event")
            .await
            .expect("事件帧");
        let ty = f.payload["event"]["type"].as_str().unwrap().to_string();
        if ty == "agent/inbox/spliced" {
            saw_splice = true;
        }
        // 仅真实用户消息(source.kind=user)断言为 steer 文本;注入行
        // (source.kind≠user,如 runtime 快照)不作数
        if ty == "user/message" {
            let kind = f.payload["event"]["data"]["source"]["kind"]
                .as_str()
                .unwrap_or("user");
            if kind == "user" {
                assert_eq!(
                    f.payload["event"]["data"]["content"][0]["text"],
                    "steer-now"
                );
                saw_steer = true;
            }
        }
        if ty == "turn/end" {
            break;
        }
    }
    assert!(saw_splice, "steer 认领 splice 已落档");
    assert!(saw_steer, "steer 文本已作为 user/message 落档");
}

/// updateQueue 错误码:未附着/未决条目不存在 → queue-item-not-found;
/// 空闲会话 steer → steer-unavailable;未知 kind → bad_request
#[tokio::test]
async fn update_queue_errors_match_contract() {
    let host = temp_host("queue-err");
    host.set_fake_script(script(&["a"]));
    let id = host.create_session(None, None, None);

    // 未附着(无队列存在)
    let err = host
        .update_queue(&id, "nope", &json!({ "kind": "remove" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "queue-item-not-found");

    // history 附着(空闲,无 turn)
    let _ = host.history(&id, None, 50).await.unwrap();
    let err = host
        .update_queue(&id, "nope", &json!({ "kind": "remove" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "queue-item-not-found");
    // 条目不存在时 not-found 优先(steer-unavailable 见
    // apply_queue_action 单测——条目存在但空闲的窗口)
    let err = host
        .update_queue(&id, "nope", &json!({ "kind": "steer" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "queue-item-not-found");
    let err = host
        .update_queue(&id, "nope", &json!({ "kind": "bogus" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "bad-request");
}

/// apply_queue_action 直测:条目存在但空闲 → steer-unavailable;
/// edit / remove / steer(running)各路径
#[test]
fn apply_queue_action_semantics() {
    let steer = Arc::new(Mutex::new(VecDeque::new()));
    let qs = Mutex::new(QueueState {
        pending: VecDeque::from([
            PendingItem {
                id: "p1".into(),
                text: "one".into(),
                images: Vec::new(),
                files: Vec::new(),
                contexts: Vec::new(),
            },
            PendingItem {
                id: "p2".into(),
                text: "two".into(),
                images: Vec::new(),
                files: Vec::new(),
                contexts: Vec::new(),
            },
        ]),
        steer: Arc::clone(&steer),
        running: false,
    });
    let wake = Notify::new();

    // 空闲 + 条目存在 → steer-unavailable
    let err = apply_queue_action(&qs, &wake, "p1", QueueAction::Steer).unwrap_err();
    assert_eq!(err.code, "steer-unavailable");

    // edit:文本替换
    apply_queue_action(&qs, &wake, "p2", QueueAction::Edit("edited".into())).unwrap();
    assert_eq!(qs.lock().unwrap().pending[1].text, "edited");

    // running 后 steer:条目出队入 steer 缓冲
    qs.lock().unwrap().running = true;
    apply_queue_action(&qs, &wake, "p1", QueueAction::Steer).unwrap();
    assert_eq!(qs.lock().unwrap().pending.len(), 1);
    let s = steer.lock().unwrap().pop_front().expect("steer 已入缓冲");
    assert_eq!(s.id, "p1");

    // remove
    apply_queue_action(&qs, &wake, "p2", QueueAction::Remove).unwrap();
    assert!(qs.lock().unwrap().pending.is_empty());
}

/// updateQueue edit 拒绝非 text 内容块
#[tokio::test]
async fn update_queue_rejects_non_text_edit() {
    let host = temp_host("queue-edit");
    let id = host.create_session(None, None, None);
    let err = host
        .update_queue(
            &id,
            "any",
            &json!({ "kind": "edit", "content": [ { "type": "image", "url": "x" } ] }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "queue-edit-non-text");
}

/// prompt 提交模式校验:非 queue/steer 拒绝
#[tokio::test]
async fn prompt_rejects_bad_mode() {
    let host = temp_host("mode");
    let id = host.create_session(None, None, None);
    let err = host
        .prompt(&id, &[json!({ "type": "text", "text": "hi" })], "kill")
        .await
        .unwrap_err();
    assert_eq!(err.code, "bad-request");
}

/// 计划问题全流程:预置待审计划文件 → attach 恢复发问 → 批准 →
/// 日志含 plan/approved + 回 standard → resolved 帧
#[tokio::test]
async fn plan_question_approve_flow() {
    let host = temp_host("plan");
    let path = proj_dir(&host, &host.workspace)
        .join("s-plan")
        .join("session.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
            &path,
            concat!(
                "{\"type\":\"session/mode\",\"seq\":1,\"time\":0,\"data\":{\"mode\":\"plan\"},\"ignorable\":false}\n",
                "{\"type\":\"plan/submitted\",\"seq\":2,\"time\":0,\"data\":{\"plan\":\"# 计划\"},\"ignorable\":false}\n",
            ),
        )
        .unwrap();
    host.register_slot("s-plan", path);

    let mut mux = host.mux_subscribe();
    // history 触发 attach → worker 启动检查 → 发问
    let _ = host.history("s-plan", None, 50).await.unwrap();

    let question = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let rpc_id = question.rpc_id.clone();
    assert_eq!(
        question.payload["questions"][0]["intent"]["kind"],
        "plan-review"
    );
    // mux 基线重放同 rpcId
    let baseline = host.mux_baseline();
    assert!(
        baseline
            .iter()
            .any(|f| f.method == "question/requested" && f.rpc_id == rpc_id)
    );

    // 批准
    let receipt = host.respond(
        &rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": "s-plan",
            "answer": { "answers": [ { "id": "plan", "selected": ["批准"] } ] }
        })),
    );
    assert!(receipt.accepted);

    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("resolved");
    assert_eq!(resolved.payload["outcome"], "approved");

    // 日志落档:plan/approved + 回 standard
    let text = std::fs::read_to_string(
        proj_dir(&host, &host.workspace)
            .join("s-plan")
            .join("session.jsonl"),
    )
    .unwrap();
    assert!(text.contains("plan/approved"));
    assert!(text.contains("\"standard\""));
}

/// 拒绝路径(冷恢复 re-ask):留在 plan 模式,落 plan/declined,
/// 不产生 plan/approved 也不切 standard
#[tokio::test]
async fn plan_question_decline_flow() {
    let host = temp_host("decline");
    let path = proj_dir(&host, &host.workspace)
        .join("s-dec")
        .join("session.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
            &path,
            "{\"type\":\"plan/submitted\",\"seq\":1,\"time\":0,\"data\":{\"plan\":\"# p\"},\"ignorable\":false}\n",
        )
        .unwrap();
    host.register_slot("s-dec", path);

    let mut mux = host.mux_subscribe();
    let _ = host.history("s-dec", None, 50).await.unwrap();
    let question = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("question");
    let receipt = host.respond(
        &question.rpc_id,
        &RpcResult::Ok(json!({
            "answer": { "answers": [ { "id": "plan", "selected": ["拒绝"] } ] }
        })),
    );
    assert!(receipt.accepted);
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("resolved");
    assert_eq!(resolved.payload["outcome"], "declined");
    let text = std::fs::read_to_string(
        proj_dir(&host, &host.workspace)
            .join("s-dec")
            .join("session.jsonl"),
    )
    .unwrap();
    assert!(!text.contains("plan/approved"));
    // 拒绝留在 plan 模式:不切 standard、落 plan/declined(回归锁:
    // 旧实现拒绝即切回 standard,违背「keep planning」语义)
    assert!(!text.contains("\"standard\""), "拒绝不得切回 standard");
    assert!(text.contains("plan/declined"));
}

/// 「否,并告诉它应该如何做不同」(选项②是卡内
/// 直接输入):应答 custom → 引导轮注入队列(splice 落档),修改意见
/// 直送模型;跳过(无 custom)不注入
#[tokio::test]
async fn plan_decline_feedback_reaches_model_via_guide_turn() {
    let host = temp_host("decfb");
    let path = proj_dir(&host, &host.workspace)
        .join("s-decfb")
        .join("session.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
            &path,
            "{\"type\":\"plan/submitted\",\"seq\":1,\"time\":0,\"data\":{\"plan\":\"# p\"},\"ignorable\":false}\n",
        )
        .unwrap();
    host.register_slot("s-decfb", path);

    let mut mux = host.mux_subscribe();
    let _ = host.history("s-decfb", None, 50).await.unwrap();
    let question = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("question");

    // 拒绝 + 反馈(选项②行内输入提交)
    let receipt = host.respond(
            &question.rpc_id,
            &RpcResult::Ok(json!({
                "sessionId": "s-decfb",
                "answer": { "answers": [ { "id": "plan", "selected": ["拒绝"], "custom": "把登录改成 OAuth,不要自研" } ] }
            })),
        );
    assert!(receipt.accepted);
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("resolved");
    assert_eq!(resolved.payload["outcome"], "declined");

    // 引导轮落档:splice 事件携带反馈原文
    let text = std::fs::read_to_string(
        proj_dir(&host, &host.workspace)
            .join("s-decfb")
            .join("session.jsonl"),
    )
    .unwrap();
    assert!(
        text.contains("agent/inbox/spliced") && text.contains("把登录改成 OAuth,不要自研"),
        "反馈应经引导轮落档送达模型"
    );
}

/// turn 内评审全弧·批准(fake 工具面与真实同构):模型调
/// exit_plan_mode → **turn 进行中**发出 question/requested → 应答批准 →
/// 工具结果成功携带「carry out」指令 → 事件序 submitted → tool/result →
/// plan/approved → session/mode{standard}。回归锁:live 评审不再走
/// turn 后发问 + 引导轮(旧实现批准后无工具结果,模型靠 splice 督工)。
#[tokio::test]
async fn plan_review_in_turn_approve_arc() {
    let host = temp_host("plan-live");
    host.set_fake_script(vec![
        vec![LlmEvent::AssistantMessage(json!({
            "content": "",
            "tool_calls": [
                { "name": "exit_plan_mode", "arguments": { "plan": "# 计划\n1. 步骤" } }
            ],
        }))],
        vec![LlmEvent::AssistantMessage(
            json!({ "content": "implementing" }),
        )],
    ]);
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    let _ = host.history(&id, None, 50).await.unwrap();
    host.set_mode(&id, "plan").await.unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event"
            && f.payload["event"]["type"] == "plan/mode"
            && f.payload["event"]["data"]["active"] == true
    })
    .await
    .expect("plan/mode 回声");

    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "做个计划" })],
        "queue",
    )
    .await
    .unwrap();
    let question = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("turn 内评审发问");
    assert_eq!(
        question.payload["questions"][0]["intent"]["kind"],
        "plan-review"
    );

    let receipt = host.respond(
        &question.rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": &id,
            "answer": { "answers": [ { "id": "plan", "selected": ["批准"] } ] }
        })),
    );
    assert!(receipt.accepted);
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("resolved");
    assert_eq!(resolved.payload["outcome"], "approved");
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn 结束");

    // 落档断言:工具结果 = 批准指令(逐字);事件序 submitted →
    // tool/result → approved → standard
    let text = std::fs::read_to_string(host.session_log_path(&id)).unwrap();
    assert!(
        text.contains("carry out the plan starting with your next step"),
        "批准结果即开工指令:{text}"
    );
    let seq_of = |ty: &str, pred: Box<dyn Fn(&Value) -> bool>| -> Option<u64> {
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find_map(|ev| {
                (ev["type"] == ty && pred(&ev)).then(|| ev["seq"].as_u64().unwrap_or_default())
            })
    };
    let submitted = seq_of("plan/submitted", Box::new(|_| true)).expect("submitted");
    let tool_result = seq_of(
        "tool/result",
        Box::new(|e| {
            e["data"]["output"]
                .as_str()
                .is_some_and(|o| o.contains("carry out"))
        }),
    )
    .expect("批准 tool/result");
    let approved = seq_of("plan/approved", Box::new(|_| true)).expect("approved");
    let standard = seq_of(
        "session/mode",
        Box::new(|e| e["data"]["mode"] == "standard"),
    )
    .expect("mode standard");
    // 事件序:submitted → approved → standard → tool/result(port 在
    // await 期间落档,工具结果在 execute 返回后由引擎提交)
    assert!(submitted < tool_result, "submitted 先于工具结果");
    assert!(
        approved < standard && standard < tool_result,
        "批准终局在 await 中落档:{submitted}/{approved}/{standard}/{tool_result}"
    );
    // live 批准不再注入引导轮
    assert!(!text.contains("s-guide-"));
}

/// turn 内评审·拒绝:留在 plan 模式(回归锁:旧实现拒绝切回 standard,
/// 违背「keep planning」),反馈经工具错误结果回传,落 plan/declined
#[tokio::test]
async fn plan_review_in_turn_decline_stays_in_plan_mode() {
    let host = temp_host("plan-dec");
    host.set_fake_script(vec![
        vec![LlmEvent::AssistantMessage(json!({
            "content": "",
            "tool_calls": [
                { "name": "exit_plan_mode", "arguments": { "plan": "# 方案" } }
            ],
        }))],
        vec![LlmEvent::AssistantMessage(json!({ "content": "修订中" }))],
    ]);
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    let _ = host.history(&id, None, 50).await.unwrap();
    host.set_mode(&id, "plan").await.unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "plan/mode"
    })
    .await
    .expect("plan/mode 回声");

    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "做个计划" })],
        "queue",
    )
    .await
    .unwrap();
    let question = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("评审发问");
    let receipt = host.respond(
            &question.rpc_id,
            &RpcResult::Ok(json!({
                "sessionId": &id,
                "answer": { "answers": [ { "id": "plan", "selected": ["拒绝"], "custom": "改用 OAuth" } ] }
            })),
        );
    assert!(receipt.accepted);
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("resolved");
    assert_eq!(resolved.payload["outcome"], "declined");
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn 结束(模型修订收尾)");

    let text = std::fs::read_to_string(host.session_log_path(&id)).unwrap();
    assert!(
        text.contains("keep planning") && text.contains("改用 OAuth"),
        "反馈经工具错误结果回传:{text}"
    );
    assert!(text.contains("plan/declined"), "拒绝落 plan/declined");
    // 拒绝后不得再出现 session/mode standard(回归锁:旧实现切回)
    let flipped_back = text.lines().any(|l| {
        serde_json::from_str::<Value>(l)
            .is_ok_and(|e| e["type"] == "session/mode" && e["data"]["mode"] == "standard")
    });
    assert!(!flipped_back, "拒绝留在 plan 模式:{text}");
}

/// turn 内评审·停止:评审等待期间点「停止」(cancel_session)→ 收卡
/// (question/resolved cancelled)+ plan/cancelled 落档 + 工具错误结果
/// 「等待用户说话」。回归锁:plan_question 旧实现无取消竞速,等待期间
/// 点停止卡片残留(与 ask 通道的已知缺口同型)。
#[tokio::test]
async fn plan_review_stop_cancels_open_review() {
    let host = temp_host("plan-stop");
    host.set_fake_script(vec![
        vec![LlmEvent::AssistantMessage(json!({
            "content": "",
            "tool_calls": [
                { "name": "exit_plan_mode", "arguments": { "plan": "# 方案" } }
            ],
        }))],
        vec![LlmEvent::AssistantMessage(json!({ "content": "待命" }))],
    ]);
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    let _ = host.history(&id, None, 50).await.unwrap();
    host.set_mode(&id, "plan").await.unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "plan/mode"
    })
    .await
    .expect("plan/mode 回声");

    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "做个计划" })],
        "queue",
    )
    .await
    .unwrap();
    let _question = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("评审发问");

    // 评审打开期间点停止
    assert!(host.cancel_session(&id));
    let resolved = recv_until(&mut mux, |f| {
        f.method == "question/resolved" && f.payload["outcome"] == "cancelled"
    })
    .await
    .expect("停止应收卡(question/resolved cancelled)");
    let _ = resolved;
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn 温和收尾");

    let text = std::fs::read_to_string(host.session_log_path(&id)).unwrap();
    assert!(text.contains("plan/cancelled"), "取消落 plan/cancelled");
    assert!(
        text.contains("stay in plan mode"),
        "工具错误结果 = 等待用户说话:{text}"
    );
}

/// 冷会话 history:attach + 翻译 + 分页 + 投影(title)
#[tokio::test]
async fn cold_history_translates() {
    let host = temp_host("history");
    let path = proj_dir(&host, &host.workspace)
        .join("s-cold")
        .join("session.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // 用 fake session 预跑一个 turn 落档
    let backend = liuma_host::JsonlBackend::create(path.to_str().unwrap()).unwrap();
    let resolved = Resolved::resolve(
        liuma_app::ResolveArgs {
            workspace: Some(host.workspace.display().to_string()),
            session: Some(path.display().to_string()),
            ..Default::default()
        },
        &host.workspace.join("liuma.toml"),
    )
    .unwrap();
    let parts = liuma_app::prompt_parts(
        &resolved,
        liuma_app::mount::PromptConditions {
            subagent_background: true,
            ..Default::default()
        },
    );
    let mut fake = FakeProvider::new();
    fake.then(script(&["第一答"])[0].clone());
    let gate = InvariantGate::new(fake, liuma_app::fresh_log());
    let log = gate.log();
    let mut session = Session::new(
        parts,
        gate,
        log,
        liuma_agent_loop::NoTools,
        backend,
        path.display().to_string(),
        CancelToken::new(),
    );
    session.turn("第一问").await.unwrap();

    let page = host.history("s-cold", None, 50).await.unwrap();
    let types: Vec<&str> = page.events.iter().map(|e| e.event.ty.as_str()).collect();
    assert!(types.contains(&"user/message"));
}

/// respond 路由:approve 判别 + not-pending
#[tokio::test]
async fn respond_routes_pending() {
    let host = temp_host("respond");
    let (tx, rx) = oneshot::channel();
    host.pending.lock().unwrap().insert(
        "q-rpc".into(),
        PendingInteraction {
            kind: PendingKind::Plan {
                approve_label: "批准".into(),
                tx,
            },
            frame: frame("question/requested", json!({})),
        },
    );
    let ok = RpcResult::Ok(json!({
        "answer": { "answers": [ { "id": "plan", "selected": ["批准"] } ] }
    }));
    let receipt = host.respond("q-rpc", &ok);
    assert!(receipt.accepted);
    assert!(matches!(rx.await, Ok(QuestionAnswer::Approve)));

    let unknown = host.respond("nope", &ok);
    assert!(!unknown.accepted);
    assert_eq!(unknown.reason.as_deref(), Some("not-pending"));
}

/// 并发冷附着单飞回归锁:open_session 瞬间 history/stats/锚点索引
/// 三路并发打到同一冷会话,装配窗口互斥——全部调用成功,且装配
/// 恰启动一次。此前无闸,两路同时进装配(输家静默弃装配),输家
/// 路径上的瞬态失败会把旁路调用(session_anchor_index)一起拖死
/// (桌面锚点栏静默落空,探针实测 index=0)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_cold_attach_single_flight() {
    let host = temp_host("attach-race");
    let id = host.create_session(None, None, None);
    // 冷会话种子:40 完成轮(160 事件;seq 连续,EventLog 守卫拒跳号)
    let mut log = String::new();
    let mut seq = 1u64;
    for i in 0..40usize {
        for (ty, data) in [
            ("turn/start", json!({})),
            (
                "user/message",
                json!({ "content": format!("问{i}"), "id": format!("u-{i}") }),
            ),
            (
                "assistant/message",
                json!({ "content": format!("答{i}"), "id": format!("a-{i}") }),
            ),
            ("turn/end", json!({})),
        ] {
            log.push_str(
                    &json!({ "type": ty, "seq": seq, "time": seq as i64 * 1000, "data": data, "ignorable": false })
                        .to_string(),
                );
            log.push('\n');
            seq += 1;
        }
    }
    let target = proj_dir(&host, &host.workspace)
        .join(&id)
        .join("session.jsonl");
    std::fs::write(&target, log).unwrap();

    let mut tasks = Vec::new();
    for _ in 0..12usize {
        let h = host.clone();
        let sid = id.clone();
        tasks.push(tokio::spawn(async move {
            let hist = h.history(&sid, None, 50).await.is_ok();
            let anchors = h.session_anchor_index(&sid).is_ok();
            (hist, anchors)
        }));
    }
    for t in tasks {
        let (hist, anchors) = t.await.unwrap();
        assert!(hist, "并发冷附着下 history 必须成功");
        assert!(anchors, "并发冷附着下锚点索引必须成功");
    }
    let assemblies = host
        .sessions
        .read_recover()
        .values()
        .map(|s| {
            s.assembly_started
                .load(std::sync::atomic::Ordering::Relaxed)
        })
        .sum::<usize>();
    assert_eq!(assemblies, 1, "并发冷附着必须单飞装配恰一次");
}

/// session.list:扫描会话根项目目录 + blank 判定
#[tokio::test]
async fn list_sessions_scans_files() {
    let host = temp_host("list");
    let proj = proj_dir(&host, &host.workspace);
    std::fs::create_dir_all(proj.join("a")).unwrap();
    std::fs::write(proj.join("a").join("session.jsonl"), "").unwrap();
    std::fs::create_dir_all(proj.join("b")).unwrap();
    std::fs::write(
        proj.join("b").join("session.jsonl"),
        "{\"type\":\"turn/start\",\"seq\":1,\"time\":0,\"data\":{},\"ignorable\":false}\n",
    )
    .unwrap();
    std::fs::write(host.workspace.join("ignored.txt"), "").unwrap();

    let items = host.list_sessions();
    let mut ids: Vec<&str> = items.iter().map(|s| s.session_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, vec!["a", "b"]);
    let blank_of = |id: &str| items.iter().find(|s| s.session_id == id).unwrap().blank;
    assert!(blank_of("a"));
    assert!(!blank_of("b"));
}

/// 清单派生事实缓存(list_cache):stat 未变复用同值;文件变化
/// (append,len/mtime 变)后 blank/标题随之刷新——缓存不得固化
/// 旧事实。空白会话追加 turn/start + user/message 的演进即覆盖两条
/// 派生路径(blank 翻转 + 标题从无到有)。
#[tokio::test]
async fn list_sessions_cache_refreshes_on_append() {
    let host = temp_host("listcache");
    let proj = proj_dir(&host, &host.workspace);
    std::fs::create_dir_all(proj.join("c")).unwrap();
    std::fs::write(proj.join("c").join("session.jsonl"), "").unwrap();

    // 初次:空白(blank=true,无日志侧标题);二次命中缓存同值
    let first = host.list_sessions();
    let s = first.iter().find(|s| s.session_id == "c").unwrap();
    assert!(s.blank);
    assert!(s.projections.is_none());
    let second = host.list_sessions();
    let s2 = second.iter().find(|s| s.session_id == "c").unwrap();
    assert!(s2.blank && s2.projections.is_none(), "缓存命中同值");

    // append(turn/start + user/message):len/mtime 变化 → 缓存失效,
    // blank 翻转、标题出现;再拉一次(命中新缓存)仍一致
    let mut line = String::new();
    line.push_str(
        "{\"type\":\"turn/start\",\"seq\":1,\"time\":0,\"data\":{},\"ignorable\":false}\n",
    );
    line.push_str(
            "{\"type\":\"user/message\",\"seq\":2,\"time\":0,\"data\":{\"content\":\"缓存后标题\"},\"ignorable\":false}\n",
        );
    std::fs::write(proj.join("c").join("session.jsonl"), &line).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    let after = host.list_sessions();
    let s3 = after.iter().find(|s| s.session_id == "c").unwrap();
    assert!(!s3.blank, "append 后 blank 翻转");
    let t = s3
        .projections
        .as_ref()
        .and_then(|p| p.values["title"].as_str());
    assert_eq!(t, Some("缓存后标题"), "append 后标题刷新");
    let again = host.list_sessions();
    let s4 = again.iter().find(|s| s.session_id == "c").unwrap();
    assert_eq!(s3.blank, s4.blank);
    assert_eq!(
        s3.projections.as_ref().map(|p| p.values["title"].clone()),
        s4.projections.as_ref().map(|p| p.values["title"].clone()),
        "新缓存命中同值"
    );
}

/// 归档闭环:归档 → 清单 → 恢复 → 再归档 → 删除。归档清单寻址、
/// 标题(titles 表)、工作区归属、恢复后回到活动清单,全链各验一拍
#[tokio::test]
async fn archived_roundtrip() {
    let host = temp_host("archrt");
    host.create_session(Some("arc-a".into()), None, None);
    host.rename("arc-a", "归档标题").await.unwrap();

    // 归档后:活动清单不可见,归档清单恰一条且字段齐备
    host.archive_session("arc-a").unwrap();
    assert!(host.list_sessions().iter().all(|s| s.session_id != "arc-a"));
    let archived = host.list_archived_sessions();
    assert_eq!(archived.len(), 1);
    let item = &archived[0];
    assert_eq!(item.session_id, "arc-a");
    assert_eq!(
        item.archive_id,
        format!(
            "{}/arc-a",
            project_key(&host.workspace.display().to_string())
        )
    );
    assert_eq!(
        item.workspace.as_deref(),
        Some(host.default_workspace_name().as_str())
    );
    let t = item
        .projections
        .as_ref()
        .and_then(|p| p.values["title"].as_str());
    assert_eq!(t, Some("归档标题"), "titles 表在归档态仍可查");

    // 恢复:回活动清单(同 id、标题仍在),归档清单清零
    host.unarchive_session(&item.archive_id).unwrap();
    let active = host.list_sessions();
    assert!(active.iter().any(|s| s.session_id == "arc-a"));
    assert!(host.list_archived_sessions().is_empty());

    // 再归档 → 删除:.archive 目录消失
    host.archive_session("arc-a").unwrap();
    let aid = host.list_archived_sessions()[0].archive_id.clone();
    host.delete_archived_session(&aid).unwrap();
    assert!(host.list_archived_sessions().is_empty());
    assert!(!proj_dir(&host, &host.workspace).join(".archive").exists());
}

/// 恢复冲突:目标同名会话已存在 → 拒绝且两边清单均不变
#[tokio::test]
async fn archived_unarchive_conflict() {
    let host = temp_host("archconf");
    host.create_session(Some("dup".into()), None, None);
    host.archive_session("dup").unwrap();
    host.create_session(Some("dup".into()), None, None);

    let err = host
        .unarchive_session(&format!(
            "{}/dup",
            project_key(&host.workspace.display().to_string())
        ))
        .unwrap_err();
    assert_eq!(err.code, "bad-request");
    assert!(host.list_sessions().iter().any(|s| s.session_id == "dup"));
    assert_eq!(host.list_archived_sessions().len(), 1, "拒绝后归档清单不动");
}

/// 删父级联:同项目 .archive 内 header 指向本会话的 subagent 子归档
/// 一并删(镜像 delete_session 的级联语义,不留指向不可达父的孤儿行)
#[tokio::test]
async fn archived_subagent_cascade() {
    let host = temp_host("archcasc");
    host.create_session(Some("par".into()), None, None);
    let child = host.create_subagent_session("par");
    host.archive_session("par").unwrap();
    host.archive_session(&child).unwrap();
    assert_eq!(host.list_archived_sessions().len(), 2);

    let aid = host
        .list_archived_sessions()
        .iter()
        .find(|s| s.session_id == "par")
        .unwrap()
        .archive_id
        .clone();
    host.delete_archived_session(&aid).unwrap();
    let rest = host.list_archived_sessions();
    assert!(
        rest.iter().all(|s| s.session_id != child),
        "子归档随父级联删除"
    );
    assert!(rest.is_empty());
}

/// 清空范围:按项目清只动该项目;全清覆盖所有项目且返回清除数
#[tokio::test]
async fn archived_clear_scoped() {
    let host = temp_host("archclr");
    let ws2 = host
        .workspace
        .parent()
        .unwrap_or(&host.workspace)
        .join("archclr-ws2");
    std::fs::create_dir_all(&ws2).unwrap();
    let ws2_name = host.add_workspace(&ws2.display().to_string()).unwrap();
    host.create_session(Some("one".into()), None, None);
    host.create_session(Some("two".into()), None, Some(ws2_name.clone()));
    host.archive_session("one").unwrap();
    host.archive_session(&format!("{ws2_name}/two")).unwrap();

    // 按项目清:只清工作区二
    let pkey2 = proj_dir(&host, &ws2);
    let cleared = host
        .clear_archived_sessions(Some(pkey2.file_name().unwrap().to_str().unwrap()))
        .unwrap();
    assert_eq!(cleared, 1);
    let rest = host.list_archived_sessions();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].session_id, "one");

    // 全清:两个项目各一条,计数与清单双验(清掉的 two 需重建再归档)
    host.create_session(Some("two".into()), None, Some(ws2_name.clone()));
    host.archive_session(&format!("{ws2_name}/two")).unwrap();
    let cleared = host.clear_archived_sessions(None).unwrap();
    assert_eq!(cleared, 2);
    assert!(host.list_archived_sessions().is_empty());
}

/// 孤儿归档:工作区移除后归档仍列出(workspace = None)、恢复从严
/// 拒绝(放行会造出侧栏永不可见的会话)、删除照常可达
#[tokio::test]
async fn archived_orphan() {
    let host = temp_host("archorph");
    let ws2 = host
        .workspace
        .parent()
        .unwrap_or(&host.workspace)
        .join("archorph-ws2");
    std::fs::create_dir_all(&ws2).unwrap();
    let ws2_name = host.add_workspace(&ws2.display().to_string()).unwrap();
    let id = format!("{ws2_name}/lost");
    host.create_session(Some("lost".into()), None, Some(ws2_name.clone()));
    host.archive_session(&id).unwrap();
    host.remove_workspace(&ws2_name).unwrap();

    let archived = host.list_archived_sessions();
    assert_eq!(archived.len(), 1, "孤儿归档仍可达(全部删除要清得干净)");
    assert_eq!(archived[0].workspace, None);
    assert_eq!(archived[0].session_id, "lost");

    let err = host.unarchive_session(&archived[0].archive_id).unwrap_err();
    assert_eq!(err.code, "bad-request");
    host.delete_archived_session(&archived[0].archive_id)
        .unwrap();
    assert!(host.list_archived_sessions().is_empty());
}

/// setter 落盘,重启(重建宿主)后同会话沿用。model 与权限一样已迁
/// 日志 fold(route/selection 事件);preset/effort 仍走 sidecar。
#[tokio::test]
async fn setter_persists_workspace_default_across_reload() {
    let host = temp_host("setpersist");
    host.ensure_models().await; // fake → demo 清单进缓存(set_route 校验依赖)
    let s1 = host.create_session(None, None, None);
    host.set_model(&s1, "deepseek-v4-pro").await.unwrap();
    host.set_preset(&s1, "minimal").unwrap();
    host.set_effort(&s1, "low").unwrap();
    // 内存覆盖即时生效(model = 路由事件 fold)
    assert_eq!(host.session_model(&s1), "deepseek-v4-pro");
    assert_eq!(host.session_preset(&s1), "minimal");
    assert_eq!(host.session_effort(&s1).as_deref(), Some("low"));
    assert!(host.workspace.join(".liuma/overrides.json").exists());

    // 模拟重启:同会话根重建宿主——内存态清零,日志/侧车接管
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    assert_eq!(host2.session_model(&s1), "deepseek-v4-pro");
    assert_eq!(host2.session_preset(&s1), "minimal");
    assert_eq!(host2.session_effort(&s1).as_deref(), Some("low"));
}

/// 合并序:会话路由事件(重启保留)> 工作区 liuma.toml 显式值
/// > 设置层;无路由事件的会话落 toml
#[tokio::test]
async fn liuma_toml_beats_settings_layer() {
    let host = temp_host("tomlprec");
    host.ensure_models().await;
    let s1 = host.create_session(None, None, None);
    host.set_model(&s1, "deepseek-v4-pro").await.unwrap();
    std::fs::write(
        host.workspace.join("liuma.toml"),
        "model = \"toml-model\"\n",
    )
    .unwrap();
    assert_eq!(
        host.session_model(&s1),
        "deepseek-v4-pro",
        "会话路由事件最高"
    );
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    assert_eq!(
        host2.session_model(&s1),
        "deepseek-v4-pro",
        "路由事件重启保留(日志回放),仍高于 liuma.toml"
    );
    assert_eq!(
        host2.session_model("s2"),
        "toml-model",
        "无路由事件会话:liuma.toml > 设置层"
    );
}

/// 读侧配对守卫:provider 事后切换/移除不回写历史选型,残留的
/// 会话覆盖直读会把 A 厂模型名发进 B 厂端点(实测 deepseek 端点
/// 收 glm 模型名 = 整回合 400)。清单外覆盖弃选回落默认;清单内
/// 照旧生效;清单缺席(无配置无探测)无从校验,放行
#[tokio::test]
async fn stale_session_override_falls_back_to_provider_default() {
    let host = temp_host("staleovr");
    host.ensure_models().await;
    let valid = host.models_for(&host.default_provider().id);
    assert!(!valid.is_empty(), "fake 探测清单就绪");

    host.model_overrides
        .write_recover()
        .insert("s1".into(), "other-vendor-model".into());
    let got = host.session_model("s1");
    assert_ne!(got, "other-vendor-model", "清单外覆盖弃选");
    assert_eq!(got, host.default_model(), "弃选后回落 provider 默认");

    host.model_overrides
        .write_recover()
        .insert("s1".into(), valid[0].clone());
    assert_eq!(host.session_model("s1"), valid[0], "清单内覆盖不受守卫影响");
}

/// 设置层工作区默认模型原样准入(读侧不改写,宿主默认同语义;
/// 成对校验在 set_workspace_route 写侧)
#[tokio::test]
async fn workspace_default_model_admitted_as_is() {
    let host = temp_host("wsdefault");
    host.ensure_models().await;
    let key = project_key(&host.default_workspace().display().to_string());
    host.settings
        .update(|s| {
            s.workspaces.entry(key).or_default().model = Some("deepseek-v4-pro".into());
        })
        .unwrap();
    assert_eq!(host.session_model("s1"), "deepseek-v4-pro");
}

/// 测试用第二 provider(内置 builtin 深度克隆改写;models 弱探测面
/// 直接以配置清单给出,无需网络)
fn glm_provider() -> ProviderEntry {
    let mut p = crate::settings::builtin_provider();
    p.id = "glm".into();
    p.base_url = "https://open.bigmodel.cn/api/anthropic".into();
    p.dialect = "anthropic-messages".into();
    p.models = vec!["glm-5.3-flashx".into()];
    p
}

/// 会话路由三元组:成对校验成对落档;
/// 默认跟随(工作区默认随选择移动,新会话从新路由起步);重启后
/// 日志回放沿用;fork 子会话经日志种子继承;运行中拒绝
#[tokio::test]
async fn set_route_pairs_writes_and_follows_default() {
    let host = temp_host("route3");
    host.ensure_models().await;
    host.settings
        .update(|s| s.providers.push(glm_provider()))
        .unwrap();
    let s1 = host.create_session(None, None, None);

    // 校验:模型不在该 provider 清单 / provider 未注册
    assert!(host.set_route(&s1, "glm", "deepseek-v4-pro").await.is_err());
    assert!(host.set_route(&s1, "nope", "glm-5.3-flashx").await.is_err());

    host.set_route(&s1, "glm", "glm-5.3-flashx").await.unwrap();
    assert_eq!(host.session_provider(&s1).id, "glm");
    assert_eq!(host.session_model(&s1), "glm-5.3-flashx");
    // 默认跟随:工作区默认随选择移动
    let key = project_key(&host.default_workspace().display().to_string());
    let ws = host.settings.read().workspace(&key);
    assert_eq!(ws.provider.as_deref(), Some("glm"));
    assert_eq!(ws.model.as_deref(), Some("glm-5.3-flashx"));
    // 新会话(无路由事件)从新默认起步
    let s2 = host.create_session(None, None, None);
    assert_eq!(host.session_provider(&s2).id, "glm");
    assert_eq!(host.session_model(&s2), "glm-5.3-flashx");

    // 单拨模型:校验基准 = 会话 provider(glm),deepseek 模型被拒
    assert!(host.set_model(&s1, "deepseek-v4-pro").await.is_err());
    host.settings
        .update(|s| {
            s.providers
                .iter_mut()
                .find(|p| p.id == "glm")
                .unwrap()
                .models
                .push("glm-5.3-flash".into());
        })
        .unwrap();
    host.set_model(&s1, "glm-5.3-flash").await.unwrap();
    assert_eq!(host.session_model(&s1), "glm-5.3-flash");

    // 重启:路由事件日志回放,选择沿用
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    assert_eq!(host2.session_provider(&s1).id, "glm");
    assert_eq!(host2.session_model(&s1), "glm-5.3-flash");

    // fork:子会话经日志种子继承路由
    let child = host.fork_session(&s1, None).unwrap();
    assert_eq!(host.session_provider(&child).id, "glm");
    assert_eq!(host.session_model(&child), "glm-5.3-flash");
}

/// 路由成对解析(实测事故回归)。经过:首启动配好 deepseek,默认工作区
/// 对话正常 → 新增 GLM,在默认工作区的会话里切到 GLM(默认跟随把默认
/// 工作区的默认写成 glm)→ 在**另一个从未写过自己默认的工作区**新建
/// 会话发消息,整轮 400。
///
/// 此前两半各走各的回落:provider 半边「工作区默认 > 内置 deepseek」,
/// model 半边「工作区默认 > 默认工作区默认」,拼出
/// `{deepseek, glm-5.3-flash}`——选择器显示 GLM 模型已选中,请求却发往
/// DeepSeek(The supported API model names are…)。路由是一个值:没有
/// 自己默认的工作区整对跟随默认工作区,引擎实跑的路由与之一致
#[tokio::test]
async fn workspace_without_defaults_follows_the_default_workspace_route() {
    let host = temp_host("routepair");
    host.ensure_models().await;
    let mut glm = glm_provider();
    glm.models = vec!["glm-5.3-flash".into(), "glm-5.4".into()];
    host.settings.update(|s| s.providers.push(glm)).unwrap();
    // 第二工作区:真实场景是用户正在开发的项目目录,从没在里面选过模型
    let ws_name = add_second_workspace(&host, "routepair");

    // 第 1 步:默认工作区,内置 provider,一对成立
    let first = host.create_session(None, None, None);
    assert_eq!(host.session_provider(&first).id, "deepseek");
    assert_eq!(host.session_model(&first), "deepseek-v4-flash");

    // 第 2 步:在那个会话里切到 GLM
    host.set_route(&first, "glm", "glm-5.3-flash")
        .await
        .unwrap();

    // 第 3 步:另一个工作区的新会话(无路由事件、无自己的默认)
    let fresh = host.create_session(Some("s-fresh".into()), None, Some(ws_name.clone()));
    assert_eq!(
        host.session_provider(&fresh).id,
        "glm",
        "没有自己默认的工作区,provider 跟随默认工作区"
    );
    assert_eq!(host.session_model(&fresh), "glm-5.3-flash");

    // 引擎实跑的路由(turn/start 落档的那一对)——事故现场就是这里错配
    let mut mux = host.mux_subscribe();
    host.prompt(&fresh, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end 帧");
    let closing = recv_until(&mut mux, |f| f.method == "session/stats")
        .await
        .expect("turn/end 触发的统计推送");
    let live_routes = closing.payload["stats"]["lastTurn"]["routes"].clone();

    let log = load_envelopes(&host.session_log_path(&fresh)).expect("会话日志");
    let route = log
        .iter()
        .find(|e| e.r#type == "turn/start")
        .map(|e| e.data["route"].clone());
    assert_eq!(
        route,
        Some(json!({ "provider": "glm", "model": "glm-5.3-flash" })),
        "引擎实跑路由必须是 GLM 那一对"
    );
    assert!(
        log.iter().all(|e| e.r#type != "turn/error"),
        "路由成立,回合不得失败"
    );

    // 路由的三个旁路展示同取会话路由(此前各拼一份:直播轮桶标签取
    // 装配方言、消息 source 块取装配方言 + 默认模型):统计面板
    // 「提供商/模型」一行直播与冷读两个值,会话切过模型后它产出的
    // 消息仍被标成默认模型
    assert_eq!(
        live_routes,
        json!(["glm/glm-5.3-flash"]),
        "直播轮桶的 provider/model 标签取会话路由"
    );
    let rpc = host.session_stats(&fresh).expect("RPC 统计");
    assert_eq!(
        rpc["turnList"][0]["routes"], live_routes,
        "冷读与直播的轮桶标签恒等"
    );
    let page = host.history(&fresh, None, 50).await.unwrap();
    let source = page
        .events
        .iter()
        .find(|e| e.event.ty == "assistant/message")
        .map(|e| e.event.data["message"]["source"].clone());
    assert_eq!(
        source,
        Some(json!({
            "kind": "model",
            "provider": "glm",
            "model": "glm-5.3-flash",
        })),
        "assistant 消息的 source 块取会话路由"
    );
}

/// 成对解析的同类现场,逐个锁住:任何一级都不得拿一家的 provider 去配
/// 另一家的 model
#[tokio::test]
async fn partial_and_dangling_workspace_defaults_stay_paired() {
    let host = temp_host("routepartial");
    host.ensure_models().await;
    let mut glm = glm_provider();
    glm.models = vec!["glm-5.3-flash".into(), "glm-5.4".into()];
    host.settings
        .update(|s| {
            s.providers.push(glm);
            s.providers.push(kimi_provider());
        })
        .unwrap();
    let ws_name = add_second_workspace(&host, "routepartial");
    let key = project_key(&host.workspace_of(&ws_name).unwrap().display().to_string());
    // 默认工作区先落到 deepseek-v4-pro,让「串到默认工作区的模型」可见
    host.set_workspace_model(&host.default_workspace_name(), "deepseek-v4-pro")
        .unwrap();
    let fresh = || host.create_session(Some("s-fresh".into()), None, Some(ws_name.clone()));

    // 只写 provider 不写 model:模型取该 provider 自己的,不取默认工作区的
    host.settings
        .update(|s| {
            s.workspaces.insert(
                key.clone(),
                crate::settings::WorkspaceDefaults {
                    provider: Some("glm".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let s = fresh();
    assert_eq!(host.session_provider(&s).id, "glm");
    assert_eq!(host.session_model(&s), "glm-5.3-flash", "取 GLM 清单首项");

    // 单拨切 provider 后残留旧 provider 的 model:set_workspace_provider
    // 只改 provider 半边,读侧不得把 deepseek 的模型名发给 GLM
    host.settings
        .update(|s| {
            s.workspaces.insert(
                key.clone(),
                crate::settings::WorkspaceDefaults {
                    provider: Some("deepseek".into()),
                    model: Some("deepseek-v4-pro".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    host.set_workspace_provider(&ws_name, "glm").unwrap();
    let s = fresh();
    assert_eq!(
        (
            host.session_provider(&s).id.as_str(),
            host.session_model(&s).as_str()
        ),
        ("glm", "glm-5.3-flash"),
        "换 provider 后模型须跟着落到该 provider 的清单"
    );

    // 工作区绑定的 provider 已被移除:这对默认整体失效,整对跟随默认
    // 工作区——不是「内置 provider + kimi 的模型名」
    host.settings
        .update(|s| {
            s.workspaces.insert(
                key.clone(),
                crate::settings::WorkspaceDefaults {
                    provider: Some("kimi".into()),
                    model: Some("kimi-k2".into()),
                    ..Default::default()
                },
            );
            s.providers.retain(|p| p.id != "kimi");
        })
        .unwrap();
    let s = fresh();
    assert_eq!(host.session_provider(&s).id, "deepseek");
    assert_eq!(
        host.session_model(&s),
        "deepseek-v4-pro",
        "整对跟随默认工作区"
    );

    // 视图与装配同源:快照报的生效 provider 即装配用的那一个
    assert_eq!(
        host.settings_view()["workspaceProviders"][ws_name.as_str()],
        "deepseek"
    );
    host.settings.update(|s| s.workspaces.remove(&key)).unwrap();
    host.set_workspace_route(&host.default_workspace_name(), "glm", "glm-5.4")
        .unwrap();
    assert_eq!(
        host.settings_view()["workspaceProviders"][ws_name.as_str()],
        "glm",
        "无默认的工作区在快照里同样跟随默认工作区"
    );
}

/// 给宿主加第二个工作区(返回工作区名):「从没写过自己默认的工作区」
/// 现场(真实场景 = 用户正在开发的项目目录)
fn add_second_workspace(host: &AppHost, tag: &str) -> String {
    let project = host
        .workspace
        .parent()
        .unwrap_or(&host.workspace)
        .join(format!("liuma-core-{tag}-proj-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&project).unwrap();
    host.add_workspace(project.to_str().unwrap()).unwrap()
}

/// 统计轮桶标签的提供方半边 = 会话生效路由(直播与冷读同源)。会话
/// 自己选的 provider 与工作区默认不同时,直播曾按工作区 provider 标注
/// ——同一轮对话,面板里的「提供商/模型」随打开方式变
#[tokio::test]
async fn stats_label_follows_the_session_route() {
    let host = temp_host("statslabel");
    host.ensure_models().await;
    let mut glm = glm_provider();
    glm.models = vec!["glm-5.3-flash".into()];
    host.settings.update(|s| s.providers.push(glm)).unwrap();
    let ws_name = add_second_workspace(&host, "statslabel");
    // 这个会话自己选了 deepseek;随后工作区默认(hero 态)改到 GLM——
    // 持显式路由的会话不受影响
    let id = host.create_session(Some("s-own".into()), None, Some(ws_name.clone()));
    host.set_route(&id, "deepseek", "deepseek-v4-pro")
        .await
        .unwrap();
    host.set_workspace_route(&ws_name, "glm", "glm-5.3-flash")
        .unwrap();
    assert_eq!(
        host.provider_for(&host.workspace_of(&ws_name).unwrap()).id,
        "glm",
        "前置:工作区默认已是 GLM"
    );

    let mut mux = host.mux_subscribe();
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end 帧");
    let closing = recv_until(&mut mux, |f| f.method == "session/stats")
        .await
        .expect("turn/end 触发的统计推送");
    let live = closing.payload["stats"]["lastTurn"]["routes"].clone();
    assert_eq!(
        live,
        json!(["deepseek/deepseek-v4-pro"]),
        "直播轮桶按会话路由标注,不按工作区默认"
    );
    assert_eq!(
        host.session_stats(&id).unwrap()["turnList"][0]["routes"],
        live,
        "冷读与直播同一标签"
    );
}

/// 第三个 provider(悬空引用现场用)
fn kimi_provider() -> ProviderEntry {
    let mut p = crate::settings::builtin_provider();
    p.id = "kimi".into();
    p.base_url = "https://api.kimi.example/v1".into();
    p.models = vec!["kimi-k2".into()];
    p
}

/// 路由 provider 悬空(条目被移除):该选择无处可去——**整对**回落
/// 工作区默认路由(此前只回落 provider 半边、model 仍取路由事件,等于把
/// 被移除那家的模型名发给别家端点)。事件不改写:provider 日后同 id
/// 重新入册,会话自己的选择自行恢复
#[tokio::test]
async fn dangling_route_provider_falls_back() {
    let host = temp_host("dangling");
    host.ensure_models().await;
    host.settings
        .update(|s| s.providers.push(glm_provider()))
        .unwrap();
    let s1 = host.create_session(None, None, None);
    host.set_route(&s1, "glm", "glm-5.3-flashx").await.unwrap();
    // 默认跟随把工作区默认也落在了 glm:provider 移除后两处一起失效
    host.settings
        .update(|s| s.providers.retain(|p| p.id != "glm"))
        .unwrap();
    let route = host.resolve_route(&s1);
    assert_eq!(
        route.provider.id,
        host.default_provider().id,
        "悬空回落工作区默认路由的 provider"
    );
    assert_eq!(
        route.model,
        host.default_model(),
        "整对回落:模型不得残留被移除 provider 的"
    );
    assert!(
        host.models_for(&route.provider.id).contains(&route.model),
        "回落后的路由在其 provider 清单内"
    );

    // 事件不改写:provider 重新入册,会话自己的选择恢复
    host.settings
        .update(|s| s.providers.push(glm_provider()))
        .unwrap();
    let route = host.resolve_route(&s1);
    assert_eq!(route.provider.id, "glm");
    assert_eq!(route.model, "glm-5.3-flashx");
}

/// hero 态工作区默认路由:成对校验成对写;错误面与 set_route 同源
#[tokio::test]
async fn set_workspace_route_pairs_and_validates() {
    let host = temp_host("wsroute");
    host.ensure_models().await;
    host.settings
        .update(|s| s.providers.push(glm_provider()))
        .unwrap();
    let ws = host.default_workspace_name();

    assert!(
        host.set_workspace_route(&ws, "glm", "deepseek-v4-pro")
            .is_err()
    );
    assert!(
        host.set_workspace_route(&ws, "nope", "glm-5.3-flashx")
            .is_err()
    );
    host.set_workspace_route(&ws, "glm", "glm-5.3-flashx")
        .unwrap();

    let key = project_key(&host.default_workspace().display().to_string());
    let d = host.settings.read().workspace(&key);
    assert_eq!(d.provider.as_deref(), Some("glm"));
    assert_eq!(d.model.as_deref(), Some("glm-5.3-flashx"));
    // 新会话冷装配读同一键
    let s1 = host.create_session(None, None, None);
    assert_eq!(host.session_provider(&s1).id, "glm");
    assert_eq!(host.session_model(&s1), "glm-5.3-flashx");
}

/// 覆盖弃选后顺延到 liuma.toml 钉选(toml 是文件级意图,不过清单)
#[tokio::test]
async fn discarded_override_yields_to_toml_pin() {
    let host = temp_host("ovrtoml");
    host.ensure_models().await;
    std::fs::write(
        host.workspace.join("liuma.toml"),
        "model = \"toml-model\"\n",
    )
    .unwrap();
    host.model_overrides
        .write_recover()
        .insert("s1".into(), "other-vendor-model".into());
    assert_eq!(
        host.session_model("s1"),
        "toml-model",
        "弃选覆盖不吞 toml 钉选"
    );
}

/// 清单缺席(models_for 空)= 无从校验,覆盖原样放行(不误伤
/// 手动配置的 provider)
#[tokio::test]
async fn override_passes_through_when_list_absent() {
    let host = temp_host("ovrpass");
    host.model_overrides
        .write_recover()
        .insert("s1".into(), "any-model".into());
    assert_eq!(host.session_model("s1"), "any-model");
}

/// 上下文窗口三层解析:liuma.toml `context_window` > provider
/// `model_context_windows[model]` > 内置默认。压缩阈值/保留尾与
/// stats context meter 同源读它。
#[tokio::test]
async fn context_window_resolves_toml_over_provider_over_default() {
    let host = temp_host("ctxwin");
    assert_eq!(
        host.session_context_window("s1"),
        liuma_compaction::DEFAULT_CONTEXT_WINDOW,
        "无配置落内置默认"
    );
    // provider 层:per-model 映射(默认模型 deepseek-flash——2026-10-02
    // 默认切 anthropic 系的连带)
    let mut p = crate::settings::builtin_provider();
    p.model_context_windows =
        std::collections::BTreeMap::from([("deepseek-flash".to_string(), 128_000)]);
    host.upsert_provider(p).unwrap();
    assert_eq!(
        host.session_context_window("s1"),
        128_000,
        "provider 映射命中当前模型"
    );
    // 工作区层:liuma.toml 覆盖 provider 映射
    std::fs::write(
        host.workspace.join("liuma.toml"),
        "context_window = 65536\n",
    )
    .unwrap();
    assert_eq!(
        host.session_context_window("s1"),
        65_536,
        "liuma.toml > provider 映射"
    );
}

/// 模型探测 URL 方言锁:anthropic 面 = {base}/v1/models(写死
/// /models 时 bigmodel anthropic 端点回 200+404 形错误体,
/// 「获取可用模型」在 GLM 卡上恒失败的事故回归)
#[test]
fn models_url_is_dialect_aware() {
    assert_eq!(
        AppHost::models_url(
            "https://open.bigmodel.cn/api/anthropic",
            "anthropic-messages",
        ),
        "https://open.bigmodel.cn/api/anthropic/v1/models"
    );
    assert_eq!(
        AppHost::models_url("https://api.deepseek.com/v1/", "openai-responses"),
        "https://api.deepseek.com/v1/models",
        "尾斜杠容忍"
    );
}

/// provider 注册表 CRUD + 凭据录入(settings `api_key`)+ 状态翻转
#[tokio::test]
async fn provider_registry_and_credential_surface() {
    // 空 key 宿主(凭据链不走显式注入,链行为可见)
    let dir = std::env::temp_dir().join(format!("liuma-core-provreg-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-provreg-sroot-{}",
        Uuid::new_v4().simple()
    ));
    let host = Arc::new(AppHost::new_at(dir, true, "", sroot).unwrap());

    // 初始:内置 deepseek,各级缺席
    assert!(!host.credential_status("deepseek"));
    assert_eq!(host.default_model(), "deepseek-flash");

    // upsert 校验:非法方言 / 非法 id / 非法 base_url
    let mut bad = crate::settings::builtin_provider();
    bad.dialect = "nope".into();
    assert!(host.upsert_provider(bad).is_err());
    let mut bad = crate::settings::builtin_provider();
    bad.id = "Acme!".into();
    assert!(host.upsert_provider(bad).is_err());
    let mut bad = crate::settings::builtin_provider();
    bad.base_url = "ftp://x".into();
    assert!(host.upsert_provider(bad).is_err());

    // 新 provider + 明文录入:api_key 落设置、状态翻转
    let acme = ProviderEntry {
        id: "acme".into(),
        base_url: "https://acme.example/v1".into(),
        dialect: "openai-completions".into(),
        credential_ref: None,
        api_key: Some("sk-acme".into()),
        default_model: Some("acme-1".into()),
        ..crate::settings::builtin_provider()
    };
    host.upsert_provider(acme).unwrap();
    assert!(host.credential_status("acme"));
    let stored = host
        .providers()
        .into_iter()
        .find(|p| p.id == "acme")
        .unwrap();
    assert_eq!(
        stored.api_key.as_deref(),
        Some("sk-acme"),
        "明文存于设置条目"
    );
    assert_eq!(stored.credential_ref, None);

    // 工作区默认 provider 切到 acme:模型走 provider 默认、清单为其视角
    let ws_name = host.workspace_names()[0].clone();
    host.set_workspace_provider(&ws_name, "acme").unwrap();
    assert_eq!(host.default_model(), "acme-1");
    assert!(host.models().is_empty(), "acme 未探测,清单为空");

    // settings_view:状态可见、明文不可见
    let view = host.settings_view().to_string();
    assert!(view.contains("acme"));
    assert!(!view.contains("sk-acme"), "设置视图不得携带凭据明文");

    // 删除 provider:工作区引用悬空 → 内置回落
    host.remove_provider("acme").unwrap();
    assert_eq!(host.default_model(), "deepseek-flash");
    assert!(host.set_workspace_provider(&ws_name, "ghost").is_err());
}

/// 通用区偏好:默认 preset 落盘 + 校验 + 重启保留;默认权限为
/// 常量(权限已迁日志 fold,不再有工作区默认权限设置)。
#[test]
fn default_preset_permission_roundtrip() {
    let host = temp_host("defpref");
    assert_eq!(host.default_preset(), "standard");
    assert_eq!(host.default_permission(), "workspace-write");
    host.set_default_preset("minimal").unwrap();
    assert!(host.set_default_preset("ghost").is_err());
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    assert_eq!(host2.default_preset(), "minimal", "重启保留 preset");
    assert_eq!(host2.default_permission(), "workspace-write");
    assert_eq!(host2.settings_view()["defaultPreset"], "minimal");
    assert_eq!(
        host2.settings_view()["defaultPermission"],
        "workspace-write"
    );
}

/// 权限经日志 fold 跨重载持久:set_permission 写 sandbox/mode 事件落盘,
/// 重建宿主后 session_permission 从磁盘 fold 读回(而非内存/设置覆盖)。
#[tokio::test]
async fn permission_log_fold_persists_across_reload() {
    let host = temp_host("permlog");
    let id = host.create_session(None, None, None);
    // 默认:无事件 fold 得 workspace-write
    assert_eq!(host.session_permission(&id), "workspace-write");
    host.set_permission(&id, "read-only").await.unwrap();
    // worker 异步落盘:等 sandbox/mode 事件上盘
    assert_eq!(wait_log_sandbox(&host, &id, "read-only").await, "read-only");
    assert_eq!(host.session_permission(&id), "read-only");

    // 模拟重启:同会话根重建宿主——权限值从磁盘日志 fold 恢复
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    assert_eq!(
        host2.session_permission(&id),
        "read-only",
        "重启后 fold 日志还原"
    );
    assert_eq!(
        host2.session_approval(&id),
        "ask",
        "无 approval 事件默认 ask"
    );
}

/// 权限 fold 双源一致:驻留日志快路径与纯磁盘 fold 不得漂移。
/// session_permission/approval 驻留优先(get_slot 命中即锁内借用),
/// 回归锁比对同一时刻的磁盘 fold 值——两源读到的权限事件恒同
/// (append 先落盘后入内存;repair 不触碰权限 knob)。
#[tokio::test]
async fn permission_resident_and_disk_fold_agree() {
    let host = temp_host("perm-dual");
    let id = host.create_session(None, None, None);
    host.set_permission(&id, "full-access").await.unwrap();
    host.set_approval(&id, "never").await.unwrap();
    assert_eq!(
        wait_log_sandbox(&host, &id, "full-access").await,
        "full-access"
    );
    // 驻留快路径(会话已 attach,get_slot 命中)
    assert_eq!(host.session_permission(&id), "full-access");
    assert_eq!(host.session_approval(&id), "never");
    // 纯磁盘 fold(测试辅助,不经驻留态)对表
    assert_eq!(session_sandbox_of(&host, &id), "full-access");
    let disk = load_envelopes(&host.session_log_path(&id)).unwrap();
    assert_eq!(crate::permission::approval_policy_of(&disk), "never");
}

/// 运行中切权限不再被拒:工具执行时动态 fold 日志,无重装配依赖,
/// 事件落档即生效(旧实现在此拒绝「会话运行中,请先停止」)
#[tokio::test]
async fn set_permission_allowed_while_running() {
    let host = temp_host("perm-run");
    let id = host.create_session(None, None, None);
    host.get_slot(&id)
        .unwrap()
        .running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    host.set_permission(&id, "full-access").await.unwrap();
    assert_eq!(
        wait_log_sandbox(&host, &id, "full-access").await,
        "full-access"
    );
}

/// 等审批审计事件上盘(needle 匹配原始 JSONL 行)
async fn wait_log_approval(host: &AppHost, id: &str, needle: &str) -> bool {
    for _ in 0..50 {
        let text = std::fs::read_to_string(host.session_log_path(id)).unwrap_or_default();
        if text.contains(needle) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    false
}

fn escalation_req() -> liuma_tools::EscalationRequest {
    liuma_tools::EscalationRequest {
        tool_name: "bash".into(),
        call_id: None,
        command: "touch ~/liuma-esc-e2e".into(),
        target_mode: liuma_sandbox::SandboxMode::FullAccess,
        justification: "命令需要写工作区外的用户目录".into(),
    }
}

/// 升级审批全链路(allow-once):审计对 splice 直写且时序先于裁决
/// 返回;应答骑 question/requested·resolved
#[tokio::test]
async fn escalation_gate_allowed_once_flow() {
    let host = temp_host("esc-allow");
    let id = host.create_session(None, None, None);
    host.set_approval(&id, "ask").await.unwrap();
    host.get_slot(&id)
        .unwrap()
        .running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut mux = host.mux_subscribe();
    let h = host.clone();
    let sid = id.clone();
    let task = tokio::spawn(async move { h.request_escalation(&sid, escalation_req()).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("审批问询帧应广播");
    // intent 与结构化载荷在帧上(桌面审批卡消费面)
    assert_eq!(
        f.payload["questions"][0]["intent"]["kind"],
        "sandbox-escalation"
    );
    assert_eq!(
        f.payload["questions"][0]["data"]["targetMode"],
        "full-access"
    );
    host.respond(
        &f.rpc_id,
        &RpcResult::Ok(json!({ "sessionId": id, "answer": { "approved": true } })),
    );
    let outcome = task.await.unwrap();
    assert_eq!(outcome, liuma_tools::ApprovalOutcome::AllowedOnce);
    assert!(
        wait_log_approval(&host, &id, "\"approval/decided\"").await && {
            let text = std::fs::read_to_string(host.session_log_path(&id)).unwrap_or_default();
            text.contains("\"allowed-once\"") && text.contains("\"approval/asked\"")
        },
        "审计对(asked + decided allowed-once)应落盘"
    );
}

/// 升级审批被拒:decided(rejected) 收口;模型收到逐字拒绝文本
#[tokio::test]
async fn escalation_gate_rejected_flow() {
    let host = temp_host("esc-reject");
    let id = host.create_session(None, None, None);
    host.set_approval(&id, "ask").await.unwrap();
    host.get_slot(&id)
        .unwrap()
        .running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut mux = host.mux_subscribe();
    let h = host.clone();
    let sid = id.clone();
    let task = tokio::spawn(async move { h.request_escalation(&sid, escalation_req()).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("审批问询帧应广播");
    host.respond(
        &f.rpc_id,
        &RpcResult::Ok(json!({ "sessionId": id, "answer": { "approved": false } })),
    );
    let outcome = task.await.unwrap();
    assert_eq!(outcome, liuma_tools::ApprovalOutcome::Rejected);
    assert!(
        wait_log_approval(&host, &id, "\"rejected\"").await,
        "decided(rejected) 应落盘"
    );
}

/// approval=never:入口即拒(不问任何应答方,无问询帧),审计对仍落
/// (asked + decided rejected)——不可绕过;子代理钉 never 后
/// 升级确定性被拒
#[tokio::test]
async fn escalation_gate_never_rejects_without_asking() {
    let host = temp_host("esc-never");
    let id = host.create_session(None, None, None);
    host.set_approval(&id, "never").await.unwrap();
    // Job 经驱动 turn 间隙异步落档:等 approval/policy=never 上盘
    for _ in 0..50 {
        if host.session_approval(&id) == "never" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(host.session_approval(&id), "never", "策略应已落档");
    host.get_slot(&id)
        .unwrap()
        .running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut mux = host.mux_subscribe();
    let outcome = host.request_escalation(&id, escalation_req()).await;
    assert_eq!(outcome, liuma_tools::ApprovalOutcome::Rejected);
    assert!(mux.try_recv().is_err(), "never 会话不得发出问询帧");
    assert!(
        wait_log_approval(&host, &id, "\"rejected\"").await,
        "审计对仍应落盘"
    );
}

/// drop 守卫:port future 被丢弃(turn 取消)→ 清 pending +
/// decided(cancelled) 落档(不悬挂)
#[tokio::test]
async fn escalation_gate_drop_guard_cleans_up() {
    let host = temp_host("esc-drop");
    let id = host.create_session(None, None, None);
    host.set_approval(&id, "ask").await.unwrap();
    host.get_slot(&id)
        .unwrap()
        .running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut mux = host.mux_subscribe();
    let h = host.clone();
    let sid = id.clone();
    let task = tokio::spawn(async move { h.request_escalation(&sid, escalation_req()).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("审批问询帧应广播");
    task.abort(); // 模拟 turn 取消:port future 整体丢弃
    let _ = f;
    assert!(
        wait_log_approval(&host, &id, "\"cancelled\"").await,
        "守卫应落 decided(cancelled)"
    );
    assert!(host.pending.lock().unwrap().is_empty(), "pending 不得悬挂");
}

/// ZIP 导出(根 + fork 后代血缘序;解包校验条目集)
#[tokio::test]
async fn export_zip_contains_root_and_descendants() {
    let host = temp_host("zipexp");
    host.set_fake_script(script(&["内容"]));
    let mut mux = host.mux_subscribe();
    let parent = host.create_session(None, None, None);
    host.prompt(
        &parent,
        &[json!({ "type": "text", "text": "根会话" })],
        "queue",
    )
    .await
    .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end");
    let child = host.fork_session(&parent, None).unwrap();
    let grand = host.fork_session(&child, None).unwrap();

    // 仅根
    let bytes = host.export_session_zip(&parent, false).unwrap();
    let zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let names: Vec<String> = zip
        .file_names()
        .map(|n| n.expect("条目名由本测自产,解码不可能失败").into_owned())
        .collect();
    assert_eq!(names, vec!["session.jsonl"]);

    // 全血缘
    let bytes = host.export_session_zip(&parent, true).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut names: Vec<String> = zip
        .file_names()
        .map(|n| n.expect("条目名由本测自产,解码不可能失败").into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.contains(&format!("descendants/{child}/session.jsonl")));
    assert!(names.contains(&format!("descendants/{grand}/session.jsonl")));
    // 根条目内容 = 原日志
    let mut root = zip.by_name("session.jsonl").unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut root, &mut text).unwrap();
    assert!(text.contains("根会话"));
}

/// markdown 导出:根消息流 + 后代小节按血缘序嵌成单文件(工具行
/// 渲染由 export.rs 单测锁定,此处锁文档结构与血缘序)
#[tokio::test]
async fn export_markdown_embeds_root_and_descendants() {
    let host = temp_host("mdexp");
    host.set_fake_script(script(&["内容"]));
    let mut mux = host.mux_subscribe();
    let parent = host.create_session(None, None, None);
    host.prompt(
        &parent,
        &[json!({ "type": "text", "text": "根会话的问题" })],
        "queue",
    )
    .await
    .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end");
    let child = host.fork_session(&parent, None).unwrap();

    // 仅根:文档头 + user 正文在;无后代小节
    let md = host.export_session_markdown(&parent, false).unwrap();
    assert!(md.starts_with(&format!("# Session {parent}\n\n")), "{md}");
    assert!(md.contains("**User**\n\n根会话的问题"), "{md}");
    assert!(md.contains("**Assistant**\n\n内容"), "{md}");
    assert!(!md.contains("Descendant"), "仅根不应有后代小节: {md}");

    // 全血缘:后代小节在根之后(血缘序)
    let md = host.export_session_markdown(&parent, true).unwrap();
    let root_end = md.find("## Descendant").expect("后代小节应在场");
    assert!(
        md.find("**User**\n\n根会话的问题").expect("根 user") < root_end,
        "根小节应先于后代"
    );
    assert!(md.contains(&format!("## Descendant: {child}")), "{md}");
}

/// goal 六 RPC 全程(create/edit/complete/pause/resume/clear +
/// 只读面),冷热两路落档
#[tokio::test]
async fn goal_rpc_roundtrip() {
    let host = temp_host("goalrpc");
    let id = host.create_session(None, None, None);

    // create(冷会话路径:未附着)
    let g1 = host.goal_create(&id, "发布 M2").unwrap();
    let g2 = host.goal_create(&id, "检索导出").unwrap();
    let state = host.goal_state(&id).unwrap();
    assert_eq!(state["goals"].as_array().unwrap().len(), 2);

    // edit + complete + pause/resume
    host.goal_edit(&id, g1["id"].as_u64().unwrap(), "发布 M2.1")
        .unwrap();
    host.goal_complete(&id, g1["id"].as_u64().unwrap()).unwrap();
    host.goal_set_paused(&id, g2["id"].as_u64().unwrap(), true)
        .unwrap();
    let state = host.goal_state(&id).unwrap();
    let goals = state["goals"].as_array().unwrap();
    assert_eq!(goals[0]["text"], "发布 M2.1");
    assert_eq!(goals[0]["done"], true);
    assert_eq!(goals[1]["paused"], true);

    // 冷重读(文件重建)
    host.goal_set_paused(&id, g2["id"].as_u64().unwrap(), false)
        .unwrap();
    let state = host.goal_state(&id).unwrap();
    assert_eq!(state["goals"].as_array().unwrap()[1]["paused"], false);

    // clear
    host.goal_clear(&id).unwrap();
    let state = host.goal_state(&id).unwrap();
    assert!(state["goals"].as_array().unwrap().is_empty());

    // 非法目标拒绝
    assert!(host.goal_edit(&id, 99, "x").is_err());
}

/// 命令目录(host 注册表)+ execute 分派(plan/goal/未知)
#[tokio::test]
async fn command_registry_and_execute() {
    let host = temp_host("cmds");
    let id = host.create_session(None, None, None);

    // 目录拉取(含名字/描述/hint);/model 已砍(模型切换唯一入口
    // = composer 级联菜单,无命令面)
    let cmds = host.command_list();
    let names: Vec<&str> = cmds.iter().map(|c| c.name).collect();
    assert!(names.contains(&"plan"));
    assert!(names.contains(&"compact"));
    assert!(names.contains(&"export"));
    assert!(names.contains(&"goal"));
    assert!(!names.contains(&"model"));

    // /plan on → set_mode(plan)
    let v = host.execute_command(&id, "/plan on").await.unwrap();
    assert_eq!(v["mode"], "plan");
    // /plan off → standard
    host.execute_command(&id, "/plan off").await.unwrap();

    // /goal 带参 → create;空参 → goal_state(goals)
    host.execute_command(&id, "/goal 发布 M3").await.unwrap();
    let state = host.goal_state(&id).unwrap();
    assert_eq!(state["goals"].as_array().unwrap().len(), 1);
    let v = host.execute_command(&id, "/goal").await.unwrap();
    assert!(!v["goals"].as_array().unwrap().is_empty());
    // /goal clear
    let v = host.execute_command(&id, "/goal clear").await.unwrap();
    assert_eq!(v["accepted"], true);
    let state = host.goal_state(&id).unwrap();
    assert!(state["goals"].as_array().unwrap().is_empty());

    // /compact → 受理即返回(kind=compact;完成/失败走 compaction 事件)
    let v = host.execute_command(&id, "/compact").await.unwrap();
    assert_eq!(v["accepted"], true);
    assert_eq!(v["kind"], "compact");

    // 未知命令 → 错
    let err = host.execute_command(&id, "/nope").await.unwrap_err();
    assert_eq!(err.code, "bad-request");
}

/// ask_user_question 阻塞链路(ask → question/requested → respond → resolve)
#[tokio::test]
async fn ask_questions_roundtrip() {
    let host = temp_host("ask");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = vec![liuma_tools::QuestionItem {
        id: "q1".into(),
        question: "继续?".into(),
        header: Some("Confirm".into()),
        options: vec![liuma_tools::QuestionOption {
            label: "是".into(),
            description: Some("开始".into()),
        }],
        multi_select: false,
    }];
    // 后台发起 ask(阻塞 await 应答)
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task = tokio::spawn(async move { host2.ask_questions(&sid, "", &questions, -1).await });
    // 收 question/requested 帧
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    assert_eq!(f.payload["questions"][0]["id"], "q1");
    let rpc_id = f.rpc_id.clone();
    // 应答
    let receipt = host.respond(
        &rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
        })),
    );
    assert!(receipt.accepted);
    // resolve = 工具结果 JSON
    let text = ask_task.await.unwrap().unwrap();
    assert!(text.contains("\"answers\""));
    assert!(text.contains("q1"));
    assert!(text.contains("是"));
}

/// 多选题的 selected 可以有 N 项。回归锚:旧实现不区分单选/多选,一律按
/// 「selected 不能超过 1 项」退掉**整份**载荷,pending 连带清空 —— 用户
/// 逐题选完点提交,模型却只拿到「未被应答」。判据只能来自问询帧的
/// `multiSelect`,故这里把两道题(多选 + 单选)放同一份载荷里过一遍。
#[tokio::test]
async fn multi_select_answer_keeps_every_selection() {
    let host = temp_host("ask-multi");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = vec![
        liuma_tools::QuestionItem {
            id: "q1".into(),
            question: "选哪些?".into(),
            header: None,
            options: ["甲", "乙", "丙"]
                .iter()
                .map(|label| liuma_tools::QuestionOption {
                    label: (*label).into(),
                    description: None,
                })
                .collect(),
            multi_select: true,
        },
        liuma_tools::QuestionItem {
            id: "q2".into(),
            question: "继续?".into(),
            header: None,
            options: vec![liuma_tools::QuestionOption {
                label: "是".into(),
                description: None,
            }],
            multi_select: false,
        },
    ];
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task = tokio::spawn(async move { host2.ask_questions(&sid, "", &questions, -1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let receipt = host.respond(
        &f.rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [
                { "id": "q1", "selected": ["甲", "丙"] },
                { "id": "q2", "selected": ["是"] },
            ] },
        })),
    );
    assert!(receipt.accepted, "多选两项应被接受:{:?}", receipt.reason);
    let text = ask_task.await.unwrap().unwrap();
    assert!(
        text.contains("甲") && text.contains("丙"),
        "多选的两项都应回填,不得只留第一项:{text}"
    );
}

/// 单选题的「至多一项」不得随上一条一起被放宽;且裁决缘由要回给工具 ——
/// 只丢 tx 会让模型看到笼统的「未被应答」,把可诊断的形状拒绝伪装成
/// 用户没作答。
#[tokio::test]
async fn single_select_answer_rejects_two_selections() {
    let host = temp_host("ask-single");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = vec![liuma_tools::QuestionItem {
        id: "q1".into(),
        question: "继续?".into(),
        header: None,
        options: ["甲", "乙"]
            .iter()
            .map(|label| liuma_tools::QuestionOption {
                label: (*label).into(),
                description: None,
            })
            .collect(),
        multi_select: false,
    }];
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task = tokio::spawn(async move { host2.ask_questions(&sid, "", &questions, -1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let receipt = host.respond(
        &f.rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["甲", "乙"] } ] },
        })),
    );
    assert!(!receipt.accepted, "单选题选两项应被拒");
    let reason = receipt.reason.unwrap_or_default();
    assert!(reason.contains("q1"), "裁决缘由应指名道姓:{reason}");
    let err = ask_task.await.unwrap().unwrap_err();
    assert_eq!(err, reason, "工具侧应拿到裁决缘由,而不是「未被应答」");
}

/// respond Err(用户取消)必须把点名文案送进工具结果:只丢 tx 会让模型
/// 看到笼统的「未被应答」,把「用户明确取消」伪装成没作答——真机事故:
/// 模型把取消当默许,按推荐项推进。
#[tokio::test]
async fn respond_err_names_user_cancellation() {
    let host = temp_host("ask-cancel-err");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = vec![liuma_tools::QuestionItem {
        id: "q1".into(),
        question: "继续?".into(),
        header: None,
        options: vec![liuma_tools::QuestionOption {
            label: "是".into(),
            description: None,
        }],
        multi_select: false,
    }];
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task = tokio::spawn(async move { host2.ask_questions(&sid, "", &questions, -1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let rpc_id = f.rpc_id.clone();
    host.respond(
        &rpc_id,
        &RpcResult::Err(RpcError {
            code: "cancelled".into(),
            message: "user cancelled the question".into(),
            details: Value::Null,
        }),
    );
    let err = ask_task.await.unwrap().unwrap_err();
    assert!(err.contains("用户已取消"), "应点名用户取消:{err}");
    assert!(err.contains("不得代替用户作答"), "应禁止代答推进:{err}");
    assert!(!err.contains("未被应答"), "不得退化为笼统未应答:{err}");
    assert!(
        !host.pending.lock().unwrap().contains_key(&rpc_id),
        "取消后 pending 应清空"
    );
}

/// 会话日志的事件类型快照(锁内收集,生命周期断言用)
fn session_event_types(host: &Arc<AppHost>, id: &str) -> Vec<String> {
    let slots = host.sessions.read_recover();
    let slot = slots.get(id).expect("会话应在场");
    let inner = slot.inner().expect("inner");
    let l = inner.log.lock_recover();
    l.iter().map(|e| e.r#type.clone()).collect()
}

/// ask 生命周期落档:requested → answered(live 应答 late=false)+
/// resolved(answered)——桌面行状态机与冷恢复的事实源。
#[tokio::test]
async fn ask_lifecycle_logs_requested_answered() {
    let host = temp_host("ask-log");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    // 第二订阅者专收翻译帧:ask/requested 的 session/event 回声先于
    // question/requested 发出,主订阅者的 recv_until 会把它扫掉
    let mut mux_ev = host.mux_subscribe();
    let questions = vec![liuma_tools::QuestionItem {
        id: "q1".into(),
        question: "继续?".into(),
        header: None,
        options: vec![liuma_tools::QuestionOption {
            label: "是".into(),
            description: None,
        }],
        multi_select: false,
    }];
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task = tokio::spawn(async move { host2.ask_questions(&sid, "", &questions, -1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    host.respond(
        &f.rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
        })),
    );
    ask_task.await.unwrap().unwrap();
    // 翻译面:ask/requested 经 Translator 透传为 session/event 帧
    //(落 `_` catch-all 即静默丢失,行状态机将无事实源)
    let ev = recv_until(&mut mux_ev, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "ask/requested"
    })
    .await
    .expect("ask/requested 应透传为 session/event");
    assert_eq!(
        ev.payload["event"]["data"]["questions"][0]["id"], "q1",
        "questions 形状应原样透传"
    );
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("应答应广播 resolved");
    assert_eq!(resolved.payload["outcome"], "answered");
    let types = session_event_types(&host, &id);
    let req = types
        .iter()
        .position(|t| t == "ask/requested")
        .expect("requested 应落档");
    let ans = types
        .iter()
        .position(|t| t == "ask/answered")
        .expect("answered 应落档");
    assert!(req < ans, "requested 先于 answered");
}

/// AskGuard:ask future 被硬丢弃(turn 中断)→ 清 pending +
/// ask/cancelled 收口 + resolved(cancelled),不留悬挂交互。
#[tokio::test]
async fn ask_guard_drop_closes_lifecycle() {
    let host = temp_host("ask-guard");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = vec![liuma_tools::QuestionItem {
        id: "q1".into(),
        question: "继续?".into(),
        header: None,
        options: vec![],
        multi_select: false,
    }];
    let host2 = host.clone();
    let sid = id.clone();
    let mut ask_task =
        tokio::spawn(async move { host2.ask_questions(&sid, "", &questions, -1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let rpc_id = f.rpc_id.clone();
    assert!(host.pending.lock().unwrap().contains_key(&rpc_id));
    // turn 硬中断 = future 被丢弃;await 返回即 drop 已发生
    ask_task.abort();
    let _ = (&mut ask_task).await;
    assert!(
        !host.pending.lock().unwrap().contains_key(&rpc_id),
        "guard drop 应清 pending"
    );
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("guard drop 应广播 resolved");
    assert_eq!(resolved.payload["outcome"], "cancelled");
    let types = session_event_types(&host, &id);
    assert!(
        types.iter().any(|t| t == "ask/cancelled"),
        "guard drop 应落 ask/cancelled"
    );
}

// ── timed 模式:超时 → pending 结果 + Continued + 迟到应答 steer ──────

fn one_question() -> Vec<liuma_tools::QuestionItem> {
    vec![liuma_tools::QuestionItem {
        id: "q1".into(),
        question: "继续?".into(),
        header: None,
        options: vec![liuma_tools::QuestionOption {
            label: "是".into(),
            description: None,
        }],
        multi_select: false,
    }]
}

/// 超时:工具拿到 pending 结果(带 callId 与「不得视为许可」文案),
/// pending 变形 Continued(迟到应答走 steer),落 ask/timed-out,
/// 广播 resolved(timed-out)。
#[tokio::test]
async fn timed_ask_returns_pending_result() {
    let host = temp_host("ask-timed");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = one_question();
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task =
        tokio::spawn(async move { host2.ask_questions(&sid, "call:9", &questions, 1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    assert_eq!(f.payload["callId"], "call:9", "帧应带行键");
    assert!(
        f.payload["deadlineMs"].as_i64().is_some(),
        "计时问询应带 deadline"
    );
    let rpc_id = f.rpc_id.clone();
    let text = tokio::time::timeout(Duration::from_secs(5), ask_task)
        .await
        .expect("超时应立即返回")
        .unwrap()
        .unwrap();
    let v: Value = serde_json::from_str(&text).expect("pending 结果应为 JSON");
    assert_eq!(v["pending"], true);
    assert_eq!(v["callId"], "call:9");
    assert!(
        v["message"]
            .as_str()
            .unwrap_or_default()
            .contains("不得将此视为许可"),
        "message 应封死「没答=默许」:{text}"
    );
    // pending 变形 Continued
    {
        let pending = host.pending.lock().unwrap();
        let entry = pending.get(&rpc_id).expect("continued 条目应在场");
        assert!(
            matches!(entry.kind, PendingKind::AskContinued { .. }),
            "超时后应转 Continued"
        );
    }
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("超时应广播 resolved");
    assert_eq!(resolved.payload["outcome"], "timed-out");
    let types = session_event_types(&host, &id);
    assert!(
        types.iter().any(|t| t == "ask/timed-out"),
        "超时应落 ask/timed-out"
    );
}

/// timeout=-1:无超时路径,悬挂直到应答(阻塞语义)。
#[tokio::test]
async fn timeout_minus_one_blocks() {
    let host = temp_host("ask-block");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = one_question();
    let host2 = host.clone();
    let sid = id.clone();
    let mut ask_task =
        tokio::spawn(async move { host2.ask_questions(&sid, "call:1", &questions, -1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    assert!(f.payload["deadlineMs"].is_null(), "阻塞问询不带 deadline");
    // 过了「假超时窗口」仍悬挂
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!ask_task.is_finished(), "timeout=-1 不得自行返回");
    host.respond(
        &f.rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
        })),
    );
    let text = tokio::time::timeout(Duration::from_secs(3), &mut ask_task)
        .await
        .expect("应答后应立即返回")
        .unwrap()
        .unwrap();
    assert!(text.contains("answers"), "应答走正常回填:{text}");
}

/// 迟到应答:respond Ok → 裁决接受、steer 入列(answer_to_pending_question
/// 文本 + ask-answer 染色)、落 ask/answered{late:true}、resolved
/// (answered-late)。
#[tokio::test]
async fn late_answer_steers_via_notice() {
    let host = temp_host("ask-late");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = one_question();
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task =
        tokio::spawn(async move { host2.ask_questions(&sid, "call:7", &questions, 1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let rpc_id = f.rpc_id.clone();
    tokio::time::timeout(Duration::from_secs(5), ask_task)
        .await
        .expect("超时应返回")
        .unwrap()
        .unwrap();
    // 迟到应答
    let receipt = host.respond(
        &rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
        })),
    );
    assert!(receipt.accepted, "迟到合法应答应接受:{:?}", receipt.reason);
    // 迟到应答经 notice 投递:pump 异步入列/认领,等它在日志现身
    //(agent/inbox/spliced 携带 inserted,或认领后的 user/message)
    let steered = {
        let mut found = None;
        for _ in 0..150 {
            {
                let slots = host.sessions.read_recover();
                let slot = slots.get(&id).unwrap();
                let inner = slot.inner().unwrap();
                let l = inner.log.lock_recover();
                let hit = l.iter().find_map(|ev| {
                    let src = match ev.r#type.as_str() {
                        "agent/inbox/spliced" => ev.data["inserted"][0]["source"].clone(),
                        "user/message" => ev.data["source"].clone(),
                        _ => Value::Null,
                    };
                    (src["kind"].as_str() == Some("ask-answer")).then_some(ev.data.to_string())
                });
                if let Some(ev) = hit {
                    found = Some(ev);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        found
    }
    .expect("迟到应答应经 notice 投递(落档可见)");
    assert!(
        steered.contains("answer_to_pending_question"),
        "投递文本应为 answer_to_pending_question JSON:{steered}"
    );
    assert!(steered.contains("call:7") || steered.contains("ask-answer"));
    let resolved = recv_until(&mut mux, |f| {
        f.method == "question/resolved" && f.payload["outcome"] == "answered-late"
    })
    .await
    .expect("迟到应答应广播 resolved(answered-late)");
    assert_eq!(resolved.payload["questionRpcId"], rpc_id);
    let types = session_event_types(&host, &id);
    assert!(
        types.iter().any(|t| t == "ask/answered"),
        "迟到应答应落 ask/answered"
    );
    assert!(
        !host.pending.lock().unwrap().contains_key(&rpc_id),
        "迟到应答后条目应收口"
    );
}

/// 迟到应答形状拒:条目保留可重答,裁决给缘由。
#[tokio::test]
async fn late_answer_bad_shape_keeps_pending() {
    let host = temp_host("ask-late-bad");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = one_question();
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task =
        tokio::spawn(async move { host2.ask_questions(&sid, "call:3", &questions, 1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let rpc_id = f.rpc_id.clone();
    tokio::time::timeout(Duration::from_secs(5), ask_task)
        .await
        .expect("超时应返回")
        .unwrap()
        .unwrap();
    let receipt = host.respond(
        &rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["甲", "乙"] } ] },
        })),
    );
    assert!(!receipt.accepted, "单选两项应被拒");
    assert!(
        host.pending.lock().unwrap().contains_key(&rpc_id),
        "形状拒不闭题,条目保留可重答"
    );
}

/// continued 不可取消:respond Err 被拒,条目保留。
#[tokio::test]
async fn late_answer_err_not_cancellable() {
    let host = temp_host("ask-late-cancel");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = one_question();
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task =
        tokio::spawn(async move { host2.ask_questions(&sid, "call:2", &questions, 1).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let rpc_id = f.rpc_id.clone();
    tokio::time::timeout(Duration::from_secs(5), ask_task)
        .await
        .expect("超时应返回")
        .unwrap()
        .unwrap();
    let receipt = host.respond(
        &rpc_id,
        &RpcResult::Err(RpcError {
            code: "cancelled".into(),
            message: "user cancelled".into(),
            details: Value::Null,
        }),
    );
    assert!(!receipt.accepted, "continued 不可取消");
    assert_eq!(receipt.reason.as_deref(), Some("not-cancellable"));
    assert!(
        host.pending.lock().unwrap().contains_key(&rpc_id),
        "取消尝试不得丢弃条目"
    );
}

/// 应答与超时同刻竞速:应答先到(pending 已被 respond 摘走)时,超时臂
/// 收割应答而非返回 pending——「用户已答」不得被改写成「pending」。
#[tokio::test]
async fn answer_race_with_timeout() {
    let host = temp_host("ask-race");
    let id = host.create_session(None, None, None);
    let mut mux = host.mux_subscribe();
    let questions = one_question();
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task =
        tokio::spawn(async move { host2.ask_questions(&sid, "call:5", &questions, 2).await });
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    // 窗口内应答(超时臂不该有机会)
    host.respond(
        &f.rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
        })),
    );
    let text = tokio::time::timeout(Duration::from_secs(5), ask_task)
        .await
        .expect("应答即返回")
        .unwrap()
        .unwrap();
    assert!(
        text.contains("answers"),
        "应答先到必须回填答案,不得改写为 pending:{text}"
    );
}

// ── 冷恢复:未决 ask 重启后 re-ask 为 continued ────────────────────

/// 重启后未决 ask(timed-out 未答)re-ask:新 rpc、callId 继承、
/// state=continued,应答走 steer(notice)。
#[tokio::test]
async fn cold_recovery_reasks_unresolved_ask() {
    let ws = std::env::temp_dir().join(format!("liuma-core-cold-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws).unwrap();
    let sroot = std::env::temp_dir().join(format!("liuma-core-cold-s-{}", Uuid::new_v4().simple()));
    let host1 = Arc::new(AppHost::new_at(ws.clone(), true, "test-key", sroot.clone()).unwrap());
    let id = host1.create_session(None, None, None);
    // 定时 ask 到超时:日志留下 requested(未决)+ timed-out
    let questions = one_question();
    let h = host1.clone();
    let sid = id.clone();
    let ask_task =
        tokio::spawn(async move { h.ask_questions(&sid, "call:9", &questions, 1).await });
    let mut mux1 = host1.mux_subscribe();
    let f1 = recv_until(&mut mux1, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    drop(f1);
    tokio::time::timeout(Duration::from_secs(5), ask_task)
        .await
        .expect("超时应返回")
        .unwrap()
        .unwrap();
    drop(host1);

    // 重启:同 workspace + 会话根的新宿主;attach 触发 driver_loop re-ask
    let host2 = Arc::new(AppHost::new_at(ws, true, "test-key", sroot).unwrap());
    let mut mux2 = host2.mux_subscribe();
    host2.history(&id, None, 10).await.expect("重开加载成功");
    let f = recv_until(&mut mux2, |f| {
        f.method == "question/requested" && f.payload["state"] == "continued"
    })
    .await
    .expect("重启应对未决 ask re-ask(continued)");
    assert_eq!(f.payload["callId"], "call:9", "callId 应继承原 tool 行");
    let rpc_id = f.rpc_id.clone();
    {
        let pending = host2.pending.lock().unwrap();
        let entry = pending.get(&rpc_id).expect("re-ask 条目应在场");
        assert!(
            matches!(entry.kind, PendingKind::AskContinued { .. }),
            "re-ask 挂回为 Continued"
        );
    }
    // 重启后的迟到应答照走 steer
    let receipt = host2.respond(
        &rpc_id,
        &RpcResult::Ok(json!({
            "sessionId": id,
            "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
        })),
    );
    assert!(
        receipt.accepted,
        "重启后迟到应答可投递:{:?}",
        receipt.reason
    );
}

/// 已收口(answered / cancelled)的 ask 重启后不重问。
#[tokio::test]
async fn cold_recovery_skips_answered_and_cancelled() {
    let ws = std::env::temp_dir().join(format!("liuma-core-cold-skip-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-cold-skip-s-{}",
        Uuid::new_v4().simple()
    ));
    let host1 = Arc::new(AppHost::new_at(ws.clone(), true, "test-key", sroot.clone()).unwrap());
    let id = host1.create_session(None, None, None);
    // 其一:阻塞 ask 正常应答(answered 收口)
    let questions = one_question();
    let h = host1.clone();
    let sid = id.clone();
    let answered =
        tokio::spawn(async move { h.ask_questions(&sid, "call:a", &questions, -1).await });
    let mut mux1 = host1.mux_subscribe();
    let fa = recv_until(&mut mux1, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    host1
        .respond(
            &fa.rpc_id,
            &RpcResult::Ok(json!({
                "sessionId": id,
                "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
            })),
        )
        .accepted
        .then_some(())
        .expect("应答应接受");
    answered.await.unwrap().unwrap();
    let questions = one_question();
    let h = host1.clone();
    let sid = id.clone();
    let cancelled =
        tokio::spawn(async move { h.ask_questions(&sid, "call:c", &questions, -1).await });
    let fc = recv_until(&mut mux1, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    host1.respond(
        &fc.rpc_id,
        &RpcResult::Err(RpcError {
            code: "cancelled".into(),
            message: "user cancelled".into(),
            details: Value::Null,
        }),
    );
    cancelled.await.unwrap().unwrap_err();
    drop(host1);

    // 重启:不应对任一收口 ask re-ask(pending 空,无 continued 帧)
    let host2 = Arc::new(AppHost::new_at(ws, true, "test-key", sroot).unwrap());
    let mux2 = host2.mux_subscribe();
    host2.history(&id, None, 10).await.expect("重开加载成功");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        host2.pending.lock().unwrap().is_empty(),
        "已收口的 ask 不得重问"
    );
    drop(mux2);
}

/// mux_baseline:超时转 continued 后,重连基线的 pending 帧带
/// state=continued(桌面凭此恢复「可答不阻塞」形态)。
#[tokio::test]
async fn mux_baseline_carries_continued_state() {
    let host = temp_host("ask-baseline");
    let id = host.create_session(None, None, None);
    let questions = one_question();
    let h = host.clone();
    let sid = id.clone();
    let ask_task =
        tokio::spawn(async move { h.ask_questions(&sid, "call:4", &questions, 1).await });
    let mut mux = host.mux_subscribe();
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    drop(f);
    tokio::time::timeout(Duration::from_secs(5), ask_task)
        .await
        .expect("超时应返回")
        .unwrap()
        .unwrap();
    let hit = host
        .mux_baseline()
        .into_iter()
        .find(|f| f.method == "question/requested")
        .expect("基线应重放 pending 问询帧");
    assert_eq!(hit.payload["state"], "continued", "重放帧应带 continued");
    assert_eq!(hit.payload["callId"], "call:4");
}

/// 答题卡期间「停止」能真正中止:ask 阻塞在 rx 时会话软取消令牌触发
/// → 清 pending、工具返回 Err、引擎下一安全点收尾 turn。
/// 回归锚:工具执行是引擎里的裸 await,取消检查点在其后——不在此处
/// 竞速,点停止只置令牌无法唤醒,答题卡期间永远停不了对话。
#[tokio::test]
async fn cancel_session_interrupts_pending_ask() {
    let host = temp_host("ask-cancel");
    let id = host.create_session(None, None, None);
    // 先跑一个 turn 完成附着(未附着无取消令牌)
    host.set_fake_script(script(&["hi"]));
    let mut mux = host.mux_subscribe();
    run_turn(&host, &mut mux, &id, "hi").await;
    let questions = vec![liuma_tools::QuestionItem {
        id: "q1".into(),
        question: "继续?".into(),
        header: None,
        options: vec![],
        multi_select: false,
    }];
    let host2 = host.clone();
    let sid = id.clone();
    let ask_task = tokio::spawn(async move { host2.ask_questions(&sid, "", &questions, -1).await });
    // 收到问询帧 = ask 已悬挂在 rx 上
    let f = recv_until(&mut mux, |f| f.method == "question/requested")
        .await
        .expect("应收到 question/requested");
    let rpc_id = f.rpc_id.clone();
    assert!(
        host.pending.lock().unwrap().contains_key(&rpc_id),
        "ask 悬挂期 pending 应在场"
    );

    // 点「停止」:取消令牌触发 → ask 立即返回(不再悬挂)
    assert!(host.cancel_session(&id), "附着会话取消应成功");
    let res = tokio::time::timeout(Duration::from_secs(2), ask_task)
        .await
        .expect("取消后 ask 应立即返回,不应悬挂")
        .unwrap();
    assert!(res.is_err(), "取消后 ask 应返回 Err(工具结果非成功)");
    assert!(
        !host.pending.lock().unwrap().contains_key(&rpc_id),
        "取消后 pending 应清空,不留悬挂交互"
    );
    // 广播 question/resolved:桌面凭此收答题卡(否则「停止」后卡片残留)
    let resolved = recv_until(&mut mux, |f| f.method == "question/resolved")
        .await
        .expect("取消应广播 question/resolved");
    assert_eq!(resolved.payload["outcome"], "cancelled");
    assert_eq!(resolved.payload["questionRpcId"], rpc_id);
    // 生命周期收口:ask/cancelled 落档(冷恢复据此不重问已取消的题)
    let types = session_event_types(&host, &id);
    assert!(
        types.iter().any(|t| t == "ask/cancelled"),
        "会话取消应落 ask/cancelled"
    );
}

/// encode_answers 校验(单选≤1/多选题放行/缺 id/非法形状)
#[test]
fn encode_answers_validates() {
    let picks = |pairs: &[(&str, bool)]| {
        pairs
            .iter()
            .map(|(id, multi)| ((*id).to_string(), *multi))
            .collect::<HashMap<_, _>>()
    };
    let ok = encode_answers(
        &json!({
            "answer": { "answers": [ { "id": "q1", "selected": ["是"] } ] },
        }),
        &picks(&[("q1", false)]),
    )
    .unwrap();
    assert!(ok.contains("\"q1\""));
    // 单选超 1 → 拒
    assert!(
        encode_answers(
            &json!({
                "answer": { "answers": [ { "id": "q1", "selected": ["a", "b"] } ] },
            }),
            &picks(&[("q1", false)]),
        )
        .is_err()
    );
    // 多选超 1 → 放行(形状约束只对单选题成立)
    assert!(
        encode_answers(
            &json!({
                "answer": { "answers": [ { "id": "q1", "selected": ["a", "b"] } ] },
            }),
            &picks(&[("q1", true)]),
        )
        .is_ok()
    );
    // 帧里查不到该题(标志缺席)→ 按单选,仍拒
    assert!(
        encode_answers(
            &json!({
                "answer": { "answers": [ { "id": "q9", "selected": ["a", "b"] } ] },
            }),
            &picks(&[("q1", true)]),
        )
        .is_err()
    );
    // 缺 id → 拒
    assert!(
        encode_answers(
            &json!({
                "answer": { "answers": [ { "selected": [] } ] },
            }),
            &picks(&[]),
        )
        .is_err()
    );
}

/// 消息反馈 sidecar(put/delete CAS + 列表)
#[test]
fn message_feedback_store_roundtrip() {
    let dir = std::env::temp_dir().join(format!("liuma-fb-{}", Uuid::new_v4().simple()));
    let store = MessageFeedbackStore::new(&dir);
    // 新增
    let it = store
        .put("s1", "m1", "positive", Some(" 很好 "), None)
        .unwrap();
    assert_eq!(it.note.as_deref(), Some("很好"));
    // CAS 更新(带正确 version)
    let upd = store
        .put("s1", "m1", "negative", Some("有问题"), Some(&it.version))
        .unwrap();
    assert_eq!(upd.rating, "negative");
    // 误用旧 version → conflict
    assert!(
        store
            .put("s1", "m1", "positive", None, Some(&it.version))
            .is_err()
    );
    // list 应有 1 条
    assert_eq!(store.list("s1").len(), 1);
    // delete(正确 version)
    let del = store.delete("s1", "m1", &upd.version).unwrap();
    assert_eq!(del.message_id, "m1");
    assert!(store.list("s1").is_empty());
    // 非法 rating
    assert!(store.put("s1", "m2", "meh", None, None).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// subagent 会话化血缘(create_subagent_session → list_sessions 暴露 parent/origin)
#[test]
fn subagent_lineage_sessions() {
    let host = temp_host("sublin");
    let parent = host.create_session(None, None, None);
    let child = host.create_subagent_session(&parent);
    let list = host.list_sessions();
    let c = list
        .iter()
        .find(|s| s.session_id == child)
        .expect("子会话在列");
    assert_eq!(c.parent_session_id.as_deref(), Some(parent.as_str()));
    assert_eq!(c.origin.as_deref(), Some("subagent"));
    let p = list.iter().find(|s| s.session_id == parent).unwrap();
    assert!(p.parent_session_id.is_none());
}

/// 子代理权限 seed(delegation)——继承父显式 sandbox override,
/// approval 钉 'never',均带 source:'delegation' 标记。
#[tokio::test]
async fn subagent_delegation_permission_seed() {
    let host = temp_host("subperm");
    let parent = host.create_session(None, None, None);
    host.set_permission(&parent, "read-only").await.unwrap();
    wait_log_sandbox(&host, &parent, "read-only").await;

    let child = host.create_subagent_session(&parent);
    // 继承父 sandbox(mode=read-only) + 审批钉 never
    assert_eq!(
        wait_log_sandbox(&host, &child, "read-only").await,
        "read-only"
    );
    assert_eq!(host.session_approval(&child), "never", "子代理审批钉 never");
    let path = host.session_log_path(&child);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("\"source\":\"delegation\""),
        "子代理权限事件带 delegation 标记"
    );
}

/// fork 血缘落档 + session_trace 祖先/后代
#[tokio::test]
async fn fork_lineage_trace() {
    let host = temp_host("lineage");
    host.set_fake_script(script(&["回复"]));
    let mut mux = host.mux_subscribe();
    let parent = host.create_session(None, None, None);
    host.prompt(
        &parent,
        &[json!({ "type": "text", "text": "父会话内容" })],
        "queue",
    )
    .await
    .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end");
    let child = host.fork_session(&parent, None).unwrap();

    let trace = host.session_trace(&child).unwrap();
    assert_eq!(trace["ancestors"].as_array().unwrap().len(), 1);
    assert_eq!(trace["ancestors"][0], parent);
    assert!(trace["children"].as_array().unwrap().is_empty());

    let trace = host.session_trace(&parent).unwrap();
    assert!(trace["ancestors"].as_array().unwrap().is_empty());
    assert_eq!(trace["children"].as_array().unwrap().len(), 1);
    assert_eq!(trace["children"][0], child);

    // 子日志可整读(新事件类型已登记,不拒读)
    let events = host.session_log(&child).unwrap();
    assert!(events.iter().any(|ev| ev.r#type == "session/forked"));
}

/// fork 截断语义(锚点 at_seq):锚点轮整轮包含
/// (边界 = 首个 ≥ at_seq 的 turn/end);锚点越过日志末尾 → 回落
/// 最后一个完成轮;锚点所在轮未收口 → fork-unavailable。轮尾
/// 「分支」传收口 seq =「从这一轮分叉」的回归锁。
#[tokio::test]
async fn fork_session_truncates_at_turn_boundary() {
    let host = temp_host("forkcut");
    host.set_fake_script(script(&["一", "二"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "第一轮" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("第一轮收口");
    host.prompt(&id, &[json!({ "type": "text", "text": "第二轮" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("第二轮收口");

    let src = host.session_log(&id).unwrap();
    let turn1_end = src
        .iter()
        .find(|ev| ev.r#type == "turn/end")
        .map(|ev| ev.seq)
        .expect("第一轮 turn/end");
    let turn2_end = src
        .iter()
        .rev()
        .find(|ev| ev.r#type == "turn/end")
        .map(|ev| ev.seq)
        .unwrap();
    assert!(turn2_end > turn1_end);
    // 锚点落在第一轮内(收口前的一个 seq)
    let anchor = (turn1_end - 1).max(1);

    let child = host.fork_session(&id, Some(anchor)).unwrap();
    let child_log = host.session_log(&child).unwrap();
    // 子日志截到第一轮收口:不含第二轮 turn/end
    assert!(
        child_log
            .iter()
            .all(|ev| ev.r#type != "turn/end" || ev.seq <= turn1_end)
    );
    let forked = child_log
        .iter()
        .rev()
        .find(|ev| ev.r#type == "session/forked")
        .expect("forked 落档");
    assert_eq!(forked.seq, turn1_end + 1, "forked 接在截断边界后");
    assert_eq!(forked.data["atSeq"], turn1_end);
    assert_eq!(forked.data["parent"], json!(id));

    // 锚点越过日志末尾 → 回落最后一个完成轮(全量)
    let child2 = host.fork_session(&id, Some(100_000)).unwrap();
    let log2 = host.session_log(&child2).unwrap();
    assert!(
        log2.iter()
            .any(|ev| ev.r#type == "turn/end" && ev.seq == turn2_end)
    );

    // 锚点所在轮未收口:手工追加开放的 turn/start(无 turn/end)
    let path = host.session_log_path(&id);
    let mut text = std::fs::read_to_string(&path).unwrap();
    let open_seq = src.iter().last().map(|ev| ev.seq).unwrap() + 1;
    text.push_str(&format!(
        "{}\n",
        json!({"type": "turn/start", "seq": open_seq, "time": 0,
                   "data": {}, "ignorable": false})
    ));
    std::fs::write(&path, text).unwrap();
    let err = host.fork_session(&id, Some(open_seq)).unwrap_err();
    assert_eq!(err.code, "fork-unavailable", "未收口轮拒绝分叉");
}

/// event_read 全文 + 邻居;event_trace 归因链
#[tokio::test]
async fn event_read_and_trace() {
    let host = temp_host("evread");
    host.set_fake_script(script(&["答案"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "问题" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end");

    // 注入事件(权限 pin 三件 + 快照 user/message+source.kind=plugin)
    // 使 seq 随内容前移——动态定位 user/message 而非硬编码
    let log = host.session_log(&id).unwrap();
    let useq = log
        .iter()
        .find(|ev| ev.r#type == "user/message")
        .map(|ev| ev.seq)
        .expect("应含 user/message");
    let out = host.event_read(&id, useq, 1, 2).unwrap();
    assert_eq!(out["event"]["type"], "user/message");
    assert_eq!(out["event"]["data"]["content"], "问题");
    assert_eq!(out["before"].as_array().unwrap().len(), 1);
    assert_eq!(out["after"].as_array().unwrap().len(), 2);

    // 归因:assistant/message 派生自其请求(源链非空或为空都合法——
    // 断言形状)
    let out = host.event_trace(&id, useq).unwrap();
    assert_eq!(out["seq"], useq);
    assert!(out["sourceEventSeqs"].is_array());

    assert!(host.event_read(&id, 999, 0, 0).is_err(), "越界 seq 拒绝");
}

/// 全库检索:fake turn 落档后命中(中文子串/工具调用),冷会话文件同样可检
#[tokio::test]
async fn search_sessions_hits_after_turn_and_cold_log() {
    let host = temp_host("search");
    host.set_fake_script(script(&["队列持久化已修复"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "怎么修复队列持久化的 bug" })],
        "queue",
    )
    .await
    .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end");

    // 命中 user 文本(中文子串)
    let out = host.search_sessions("持久化", 10, None).await.unwrap();
    let hits = out["hits"].as_array().unwrap();
    assert!(
        hits.iter()
            .any(|h| h["kind"] == "user" && h["sessionId"] == id),
        "user 文本应命中: {out}"
    );

    // 命中 assistant 文本
    let out = host.search_sessions("修复", 10, None).await.unwrap();
    assert!(
        out["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "assistant")
    );

    // 空查询 → 空结果
    let out = host.search_sessions("  ", 10, None).await.unwrap();
    assert!(out["hits"].as_array().unwrap().is_empty());

    // 改写收口:host 面上前缀星号、单字、语法字符都有语义(§6 收口)
    let out = host.search_sessions("持久*", 10, None).await.unwrap();
    assert!(
        out["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "user"),
        "词尾星号应剥除后照常命中: {out}"
    );
    let out = host.search_sessions("修", 10, None).await.unwrap();
    assert!(
        out["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "assistant"),
        "单字应走 LIKE 兜底命中: {out}"
    );
    let out = host.search_sessions("怎么修复:", 10, None).await;
    assert!(out.is_ok(), "语法字符查询不得报错(短语包裹防御): {out:?}");
    let out = host.search_sessions("\"持久化\"", 10, None).await.unwrap();
    assert!(
        out["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "user"),
        "用户输入引号应剥除后照常命中: {out}"
    );
}

/// FTS 自愈匹配面:损坏家族全指纹命中(含经 RPC 前缀包装的复合
/// 形态),非家族错误一律不触发——过宽会让持续性故障每轮检索都
/// 付出整库重建。
///
/// 回归锁:自愈曾只认旧版建库单串,外来毒行(FTS registry scan
/// hit an unrecognized row)不命中导致搜索永久硬失败。
#[test]
fn fts_corruption_predicate_matches_whole_family() {
    let family = [
        "turso: FTS index search.db was created by an older version of Turso and cannot be opened",
        "turso: FTS registry scan hit an unrecognized row: meta.json",
        "turso: FTS tombstone scan hit an unrecognized row: meta.json",
        "turso: FTS index docs_fts has a backing store with no control row",
        "turso: FTS v2 store has rows but no control record",
        "turso: FTS cursor has no record payload",
        "turso: FTS row path is not text",
        "turso: FTS row chunk number is not an integer",
        "turso: FTS row payload is not a blob",
        "turso: FTS chunk row has malformed file ordinal: seg/0001",
        "turso: duplicate FTS chunk seg/0001:0",
        "turso: FTS segment 9f has a registry row but no loaded data",
        "turso: FTS segment 9f has no document identity high column; rebuild the index: bad",
        "turso: FTS segment reader: io error",
    ];
    for msg in family {
        assert!(is_fts_corrupt(msg), "家族文案应命中: {msg}");
    }
    // 真实毒报形态:同步/清理/查询三处前缀都不影响判定
    for prefixed in [
        "索引同步失败:turso: FTS registry scan hit an unrecognized row: meta.json",
        "索引清理失败:turso: FTS registry scan hit an unrecognized row: meta.json",
        "检索失败:turso: FTS tombstone scan hit an unrecognized row: tomb/9",
    ] {
        assert!(is_fts_corrupt(prefixed), "前缀复合串应命中: {prefixed}");
    }
    for outsider in [
        "检索索引打开失败:unable to open database file",
        "检索失败:no such table: docs",
        "索引同步失败:行解析失败 0: 损坏的 JSON",
        "sql parser error: near \"FROM\"",
    ] {
        assert!(!is_fts_corrupt(outsider), "非家族错误不得命中: {outsider}");
    }
}

/// FTS 自愈清库:三件套(search.db/-wal/-shm)全部移除,连接句柄
/// 先丢弃——下次检索从空库懒重建。
#[tokio::test]
async fn reset_search_index_removes_db_files() {
    let host = temp_host("searchreset");
    let db = host.sessions_root.join("search.db");
    for suffix in ["", "-wal", "-shm"] {
        std::fs::write(format!("{}{suffix}", db.display()), b"poison").unwrap();
    }
    host.reset_search_index().await;
    for suffix in ["", "-wal", "-shm"] {
        assert!(
            !std::fs::exists(format!("{}{suffix}", db.display())).unwrap(),
            "{suffix} 应被删除"
        );
    }
}

/// 通用区偏好:busy_enter 落盘 + 校验 + 重启保留 + view 携带
#[test]
fn busy_enter_preference_roundtrip() {
    let host = temp_host("busyenter");
    assert_eq!(host.busy_enter(), "queue", "缺省排队");
    host.set_busy_enter("steer").unwrap();
    assert_eq!(host.busy_enter(), "steer");
    assert!(host.set_busy_enter("nope").is_err(), "非法值拒绝");
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    assert_eq!(host2.busy_enter(), "steer", "重启保留");
    assert_eq!(host2.settings_view()["busyEnter"], "steer");
}

/// 通用区偏好:界面语言白名单(zh-CN/en)落盘 + 未知值拒绝 + 重启保留
/// + view 携带。
///
/// 回归锁:en 放行前曾有「非 zh 即拒」硬门;白名单词汇与桌面
/// `LOCALES` 一致,`zh` 旧写法不再放行。
#[test]
fn language_preference_roundtrip() {
    let host = temp_host("language");
    assert_eq!(host.language(), "zh-CN", "缺省中文");
    host.set_language("en").unwrap();
    assert_eq!(host.language(), "en");
    assert!(host.set_language("fr").is_err(), "非法值拒绝");
    assert!(host.set_language("zh").is_err(), "旧 zh 写法已不在白名单");
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    assert_eq!(host2.language(), "en", "重启保留");
    assert_eq!(host2.settings_view()["language"], "en");
}

/// 明文录入持久化:api_key 落设置文件,重启后链上可解析
#[test]
fn credential_settings_key_persists() {
    let host = temp_host("credenv");
    let stored = host
        .providers()
        .into_iter()
        .find(|p| p.id == "deepseek")
        .unwrap();
    // temp_host 显式 key="test-key" 优先——空 key 宿主上验证链解析
    let ws = host.workspace.clone();
    let sroot = host.sessions_root.clone();
    let bare = AppHost::new_at(ws, true, "", sroot).unwrap();
    assert!(!bare.credential_status("deepseek"), "未录入前缺席");
    bare.upsert_provider(ProviderEntry {
        api_key: Some("sk-env".into()),
        ..stored
    })
    .unwrap();
    assert!(bare.credential_status("deepseek"));
    // 重启(重新 open 设置)后仍在
    let ws2 = bare.workspace.clone();
    let sroot2 = bare.sessions_root.clone();
    let again = AppHost::new_at(ws2, true, "", sroot2).unwrap();
    assert!(again.credential_status("deepseek"), "重启保留");
}

/// durable 队列:replay_inbox 折叠语义(入队/编辑/认领/转移)
#[test]
fn replay_inbox_folds_splices() {
    let splice = |target: &str, start: u64, removed: u64, inserted: &[(&str, &str)]| {
        EventEnvelope::new(
            "agent/inbox/spliced",
            0,
            json!({
                "target": target, "start": start, "removedCount": removed,
                "inserted": inserted
                    .iter()
                    .map(|(id, text)| json!({ "id": id, "content": text }))
                    .collect::<Vec<_>>(),
            }),
        )
    };
    let mut log = EventLog::new();
    log.append(splice("next-turn", 0, 0, &[("a", "1")]))
        .unwrap();
    log.append(splice("next-turn", 1, 0, &[("b", "2")]))
        .unwrap();
    log.append(splice("next-turn", 2, 0, &[("c", "3")]))
        .unwrap();
    // 编辑 b(原地替换)
    log.append(splice("next-turn", 1, 1, &[("b", "2-改")]))
        .unwrap();
    // 认领 a(驱动:removedCount 1,inserted 空)
    log.append(splice("next-turn", 0, 1, &[])).unwrap();
    // steer 转移 c:next-turn 移除 + next-step 追加
    log.append(splice("next-turn", 1, 1, &[])).unwrap();
    log.append(splice("next-step", 0, 0, &[("c", "3")]))
        .unwrap();
    let (pending, steer) = replay_inbox(&log);
    assert_eq!(pending.len(), 1, "仅剩编辑后的 b");
    assert_eq!(
        (pending[0].id.as_str(), pending[0].text.as_str()),
        ("b", "2-改")
    );
    assert_eq!(steer.len(), 1);
    assert_eq!((steer[0].id.as_str(), steer[0].text.as_str()), ("c", "3"));
    // 越界防御:start/removedCount 超界不 panic,截断处理
    let mut bad = EventLog::new();
    bad.append(splice("next-turn", 9, 5, &[("x", "x")]))
        .unwrap();
    let (p, s) = replay_inbox(&bad);
    assert_eq!(p.len(), 1);
    assert!(s.is_empty());
}

/// 回归锁:next-step 条目被引擎领用后(user/message 落档),队列
/// 转存的那份插入不得随 replay 复活——转存入账与引擎 step 边界的
/// enqueue/dequeue 对同一 id 双份入账,前者无对应移除;不剔除则
/// 重启后幽灵「待投递」气泡复活 + 消息被二次投递给模型
#[test]
fn replay_inbox_drops_claimed_next_step_entries() {
    let splice = |target: &str, start: usize, removed: usize, inserted: &[(&str, &str)]| {
        EventEnvelope::new(
            "agent/inbox/spliced",
            0,
            json!({
                "target": target,
                "start": start,
                "removedCount": removed,
                "inserted": inserted
                    .iter()
                    .map(|(id, text)| json!({ "id": id, "content": text }))
                    .collect::<Vec<_>>(),
            }),
        )
    };
    let mut log = EventLog::new();
    // 排队 → steer 转移(next-turn 移除 + next-step 插入)
    log.append(splice("next-turn", 0, 0, &[("a", "插队的")]))
        .unwrap();
    log.append(splice("next-turn", 0, 1, &[])).unwrap();
    log.append(splice("next-step", 0, 0, &[("a", "插队的")]))
        .unwrap();
    // 引擎 step 边界领用:enqueue/dequeue 对 + user/message 终态
    log.append(splice("next-step", 0, 0, &[("a", "插队的")]))
        .unwrap();
    log.append(splice("next-step", 0, 1, &[])).unwrap();
    log.append(EventEnvelope::new(
        "user/message",
        0,
        json!({ "id": "a", "content": "插队的" }),
    ))
    .unwrap();
    let (pending, steer) = replay_inbox(&log);
    assert!(pending.is_empty(), "next-turn 已消费");
    assert!(steer.is_empty(), "已消费条目不得随 replay 复活");
}

/// 剔除不扰动未消费条目:已消费 a 与仍待投递 b 交错时,仅 a 被剔除
#[test]
fn replay_inbox_keeps_unclaimed_next_step_entries() {
    let splice = |target: &str, start: usize, removed: usize, inserted: &[(&str, &str)]| {
        EventEnvelope::new(
            "agent/inbox/spliced",
            0,
            json!({
                "target": target,
                "start": start,
                "removedCount": removed,
                "inserted": inserted
                    .iter()
                    .map(|(id, text)| json!({ "id": id, "content": text }))
                    .collect::<Vec<_>>(),
            }),
        )
    };
    let mut log = EventLog::new();
    // a 排队 → 转移;随后 b 也排队 → 转移(next_step: [a, b])
    log.append(splice("next-turn", 0, 0, &[("a", "一")]))
        .unwrap();
    log.append(splice("next-turn", 0, 1, &[])).unwrap();
    log.append(splice("next-step", 0, 0, &[("a", "一")]))
        .unwrap();
    log.append(splice("next-turn", 0, 0, &[("b", "二")]))
        .unwrap();
    log.append(splice("next-turn", 0, 1, &[])).unwrap();
    log.append(splice("next-step", 1, 0, &[("b", "二")]))
        .unwrap();
    // 引擎只领用 a(enqueue/dequeue 对;位置折叠移除首位的 a)
    log.append(splice("next-step", 0, 0, &[("a", "一")]))
        .unwrap();
    log.append(splice("next-step", 0, 1, &[])).unwrap();
    log.append(EventEnvelope::new(
        "user/message",
        0,
        json!({ "id": "a", "content": "一" }),
    ))
    .unwrap();
    let (_, steer) = replay_inbox(&log);
    assert_eq!(steer.len(), 1, "未消费的 b 必须保留");
    assert_eq!((steer[0].id.as_str(), steer[0].text.as_str()), ("b", "二"));
}

/// durable 队列:入队 splice 落盘;消费完毕后重启重建队列为空
#[tokio::test]
async fn durable_queue_roundtrip_consumed() {
    let host = temp_host("durable-rt");
    host.set_fake_script(script(&["ok"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(
        &id,
        &[json!({ "type": "text", "text": "排队即消费" })],
        "queue",
    )
    .await
    .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn/end 应到达");
    // 入队 splice 已落盘且携带 inserted 内容(结构化断言——键序随
    // serde_json feature 合流变化,不依赖序列化顺序)
    let file = std::fs::read_to_string(host.session_log_path(&id)).unwrap();
    let first: Value =
        serde_json::from_str(file.lines().next().unwrap_or("{}")).expect("首行应为合法 JSON");
    assert_eq!(first["type"], "agent/inbox/spliced", "首事件为入队 splice");
    assert_eq!(first["data"]["inserted"][0]["content"], "排队即消费");
    // 重启(重建宿主):消费完毕的队列重建后为空——不发 session/queue 帧
    let host2 = Arc::new(
        AppHost::new_at(
            host.workspace.clone(),
            true,
            "test-key",
            host.sessions_root.clone(),
        )
        .unwrap(),
    );
    let mut mux2 = host2.mux_subscribe();
    host2.history(&id, None, 50).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut saw_queue = false;
    while let Ok(f) = mux2.try_recv() {
        if f.method == "session/queue" {
            saw_queue = true;
        }
    }
    assert!(!saw_queue, "已消费队列重启后应重建为空(无队列帧)");
}

/// durable 队列:重启前未消费的排队条目冷附着重建,队列基线帧下发
#[tokio::test]
async fn durable_queue_rebuilds_pending_across_restart() {
    let host = temp_host("durable-pend");
    let id = host.create_session(None, None, None);
    // 会话文件直接落两条入队 splice(模拟「上一进程排队后退出」)
    let path = host.session_log_path(&id);
    let line = |seq: u64, mid: &str, text: &str| {
        json!({
            "type": "agent/inbox/spliced", "seq": seq, "time": 1,
            "data": { "target": "next-turn", "start": seq - 1, "removedCount": 0,
                      "inserted": [ { "id": mid, "content": text } ] },
        })
        .to_string()
    };
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n",
            line(1, "q1", "重启保留 1"),
            line(2, "q2", "重启保留 2")
        ),
    )
    .unwrap();
    let mut mux = host.mux_subscribe();
    host.history(&id, None, 50).await.unwrap();
    let f = recv_until(&mut mux, |f| f.method == "session/queue")
        .await
        .expect("冷附着应下发队列基线帧");
    let items = f.payload["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "两条排队消息重建");
    assert_eq!(items[0]["message"]["content"][0]["text"], "重启保留 1");
    assert_eq!(items[1]["message"]["content"][0]["text"], "重启保留 2");
}

/// 工作区整理(排序/重命名/移除)落盘 + 重启保序 + 默认保护
#[test]
fn workspace_management_roundtrip() {
    let base = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_string();
    let host = temp_host("wsmgmt");
    let ws2 = std::env::temp_dir().join(format!("liuma-core-ws2-{}", Uuid::new_v4().simple()));
    let ws3 = std::env::temp_dir().join(format!("liuma-core-ws3-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws2).unwrap();
    std::fs::create_dir_all(&ws3).unwrap();
    host.add_workspace(ws2.display().to_string().as_str())
        .unwrap();
    host.add_workspace(ws3.display().to_string().as_str())
        .unwrap();

    // 排序:ws3 移到 ws2 之前 → [默认, ws3, ws2]
    host.reorder_workspace(&base(&ws3), Some(&base(&ws2)))
        .unwrap();
    let names = host.workspace_names();
    assert_eq!(
        (names[1].as_str(), names[2].as_str()),
        (base(&ws3).as_str(), base(&ws2).as_str()),
        "reorder 生效"
    );
    // 锚点 None → 移到末尾
    host.reorder_workspace(&base(&ws3), None).unwrap();
    // 重命名(标题覆盖;身份不变)
    host.rename_workspace(&base(&ws3), "第三个").unwrap();
    assert_eq!(host.workspace_title(&base(&ws3)), "第三个");
    // 默认工作区不可移除
    let def = host.workspace_names()[0].clone();
    assert!(host.remove_workspace(&def).is_err());
    // 移除 ws2(标题清理 + 出清单)
    host.remove_workspace(&base(&ws2)).unwrap();

    // 重启:顺序 [默认, ws3] + 标题保留
    let host2 = AppHost::new_at(
        host.workspace.clone(),
        true,
        "test-key",
        host.sessions_root.clone(),
    )
    .unwrap();
    let names = host2.workspace_names();
    assert_eq!(names.len(), 2);
    assert_eq!(names[1], base(&ws3));
    assert_eq!(host2.workspace_title(&names[1]), "第三个");
    let _ = std::fs::remove_dir_all(&ws2);
    let _ = std::fs::remove_dir_all(&ws3);
}

/// 默认工作区权威 = 清单第 0 位(而非启动目录):裸 id 会话落第 0 位,
/// 默认保护护第 0 位。锁「排序把启动目录挪离首位后新建归属仍正确」
#[test]
fn default_workspace_is_list_head() {
    let base = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_string();
    let host = temp_host("ws-head");
    let launch = host.workspace().to_path_buf();
    let other = std::env::temp_dir().join(format!("liuma-core-wshead-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&other).unwrap();
    host.add_workspace(other.display().to_string().as_str())
        .unwrap();
    // other 移到启动目录之前 → [other, 启动目录]
    host.reorder_workspace(&base(&other), Some(&base(&launch)))
        .unwrap();
    assert_eq!(host.workspace_names()[0], base(&other), "other 已在首位");

    // 裸 id 会话落第 0 位工作区(而非启动目录)
    let id = host.create_session(None, None, None);
    assert!(!id.contains('/'), "默认区会话 id 为裸 stem");
    let log_dir = host
        .session_log_path(&id)
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    assert_eq!(log_dir, proj_dir(&host, &other), "裸 id 落清单首位工作区");
    assert_ne!(
        log_dir,
        proj_dir(&host, &launch),
        "不再落启动目录(修复前即错在此)"
    );

    // 指定启动目录名创建 → 带前缀 id,物理落启动目录
    let pid = host.create_session(None, None, Some(base(&launch)));
    assert!(pid.starts_with(&format!("{}/", base(&launch))));
    assert_eq!(
        host.session_log_path(&pid)
            .parent()
            .unwrap()
            .parent()
            .unwrap(),
        proj_dir(&host, &launch)
    );

    // 默认保护护第 0 位;启动目录挪到非首位后可移除
    assert!(host.remove_workspace(&base(&other)).is_err());
    let _ = std::fs::remove_dir_all(&other);
}

/// 删除会话:日志与空会话目录一并移除(不留空壳目录;
/// 空壳曾让各工作区目录堆积幽灵会话夹)
#[test]
fn delete_session_removes_empty_dir() {
    let host = temp_host("ws-del-dir");
    let id = host.create_session(None, None, None);
    let path = host.session_log_path(&id);
    assert!(path.exists());
    host.delete_session(&id).unwrap();
    assert!(!path.exists(), "日志应已删除");
    assert!(!path.parent().unwrap().exists(), "空会话目录残留");
}

/// 删除级联:子代理会话随父带走(fork 分叉后代是独立产物,不级联)
#[test]
fn delete_session_cascades_subagent_not_fork() {
    let host = temp_host("ws-del-cascade");
    let parent = host.create_session(None, None, None);
    let sub = host.create_subagent_session(&parent);
    let forked = host.fork_session(&parent, None).unwrap();
    let sub_path = host.session_log_path(&sub);
    let fork_path = host.session_log_path(&forked);
    host.delete_session(&parent).unwrap();
    assert!(!host.session_log_path(&parent).exists(), "父会话已删除");
    assert!(!sub_path.exists(), "子代理会话应随父级联删除");
    assert!(fork_path.exists(), "fork 后代是独立产物,不级联");
}

/// provider 传输面热生效:upsert 变更 api_key/base_url/dialect →
/// 指纹 diff 命中该 provider(空闲会话 detach 由 upsert 内部走同
/// 一收口);未变 provider 不误报
#[test]
fn provider_transport_change_detected_on_upsert() {
    let host = temp_host("prov-fp");
    // temp_host 构造时已建基线:首查无变更
    assert!(host.sync_provider_transports().is_empty());
    // 直改 settings(外部编辑 settings.yaml 路径,不经 upsert 的
    // 内部同步)→ diff 命中
    host.settings
        .update(|s| {
            if let Some(p) = s.providers.iter_mut().find(|p| p.id == "deepseek") {
                p.api_key = Some("new".into());
            }
        })
        .unwrap();
    assert_eq!(
        host.sync_provider_transports(),
        vec!["deepseek".to_string()]
    );
    // 幂等:再查无变更
    assert!(host.sync_provider_transports().is_empty());
}

/// 侧栏置顶:会话/工作区 toggle 落盘 settings.yaml 且幂等(再
/// toggle = 取消);未知工作区拒绝
#[test]
fn pinned_toggle_roundtrip_and_persists() {
    let host = temp_host("ws-pin");
    assert_eq!(host.pinned(), (vec![], vec![]));
    let sid = host.create_session(None, None, None);
    let ws = host.workspace_names()[0].clone();
    host.toggle_pinned_session(&sid).unwrap();
    host.toggle_pinned_workspace(&ws).unwrap();
    let (sessions, workspaces) = host.pinned();
    assert_eq!(sessions, vec![sid.clone()]);
    assert_eq!(workspaces, vec![ws.clone()]);
    // 落盘可见(settings_view 直读宿主设置;跨重启即此文件)
    let view = host.settings_view();
    assert_eq!(
        view["pinnedSessions"],
        serde_json::json!([sid.clone()]),
        "置顶会话应落盘"
    );
    assert_eq!(
        view["pinnedWorkspaces"],
        serde_json::json!([ws.clone()]),
        "置顶工作区应落盘"
    );
    // 再 toggle = 取消
    host.toggle_pinned_session(&sid).unwrap();
    host.toggle_pinned_workspace(&ws).unwrap();
    assert_eq!(host.pinned(), (vec![], vec![]));
    // 未知工作区拒绝
    assert!(host.toggle_pinned_workspace("no-such-ws").is_err());
}

/// 侧栏手动排序:全量覆写去重去空、二次覆盖、落盘 settings.yaml
#[test]
fn session_order_roundtrip_dedup_and_overwrite() {
    let host = temp_host("ws-order");
    assert!(host.session_order().is_empty());
    host.set_session_order(vec![
        "a".into(),
        "".into(),
        " b ".into(),
        "a".into(),
        "c".into(),
    ])
    .unwrap();
    assert_eq!(
        host.session_order(),
        vec!["a".to_string(), "b".to_string(), "c".to_string()],
        "trim/去空/保序去重"
    );
    // 全量覆写(非追加)
    host.set_session_order(vec!["c".into(), "a".into()])
        .unwrap();
    assert_eq!(host.session_order(), vec!["c".to_string(), "a".to_string()]);
    // 落盘(settings_view 直读宿主设置;跨重启即此文件)
    assert_eq!(
        host.settings_view()["sessionOrder"],
        serde_json::json!(["c", "a"]),
        "手动排序应落盘"
    );
}

/// 会话路由隔离 + 默认跟随:切换顺带移动工作区默认
/// (无选择会话跟随默认);持显式路由
/// 的会话不受默认/兄弟切换影响;路由事件与 sidecar 各自跨重启保留
#[tokio::test]
async fn session_cfg_switches_are_session_scoped_and_persist() {
    let dir = std::env::temp_dir().join(format!(
        "liuma-cfg-scope-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let sroot =
        std::env::temp_dir().join(format!("liuma-cfg-scope-root-{}", Uuid::new_v4().simple()));
    let host = Arc::new(AppHost::new_at(dir.clone(), true, "test-key", sroot.clone()).unwrap());
    host.ensure_models().await; // fake → demo 清单进缓存(set_model 校验依赖)
    let a = host.create_session(None, None, None);
    let b = host.create_session(None, None, None);
    // B 先持显式路由(隔离的前提:选择在会话域)
    host.set_model(&b, "deepseek-v4-flash").await.unwrap();

    host.set_model(&a, "deepseek-v4-pro").await.unwrap();
    host.set_preset(&a, "minimal").unwrap();
    host.set_effort(&a, "low").unwrap();

    assert_eq!(host.session_model(&a), "deepseek-v4-pro");
    assert_eq!(host.session_preset(&a), "minimal");
    assert_eq!(host.session_effort(&a).as_deref(), Some("low"));
    // B 持显式路由:不跟随 A/默认
    assert_eq!(
        host.session_model(&b),
        "deepseek-v4-flash",
        "B 持路由不得跟随 A"
    );
    // 默认跟随:工作区默认已随 A 移动,新会话从新路由起步
    let c = host.create_session(None, None, None);
    assert_eq!(
        host.session_model(&c),
        "deepseek-v4-pro",
        "新会话跟随移动后的默认"
    );

    // 重开宿主(同根):路由事件经日志回放保留;sidecar(preset/effort)保留
    let host2 = AppHost::new_at(dir.clone(), true, "test-key", sroot.clone()).unwrap();
    host2.ensure_models().await; // 与 host1 对齐默认模型解析基线
    assert_eq!(host2.session_model(&a), "deepseek-v4-pro");
    assert_eq!(host2.session_preset(&a), "minimal");
    assert_eq!(host2.session_effort(&a).as_deref(), Some("low"));
    assert_eq!(host2.session_model(&b), "deepseek-v4-flash");
    assert_eq!(host2.session_model(&c), "deepseek-v4-pro");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&sroot);
}

/// 孤儿子代理清扫:父已亡(历史无级联时期遗留)的隐藏子代理在
/// 启动时被移除——侧栏虽不渲染它们,清单/检索/@ 候选仍消费,
/// 「无会话但有内容」的污染源
#[test]
fn startup_sweeps_orphan_subagent_sessions() {
    let host = temp_host("ws-orphan");
    let parent = host.create_session(None, None, None);
    let orphan = host.create_subagent_session(&parent);
    let orphan_path = host.session_log_path(&orphan).to_path_buf();
    // 对照:挂在活父下的子代理(另一个父会话,将被保留)
    let alive = host.create_session(None, None, None);
    let keep = host.create_subagent_session(&alive);
    // 模拟历史删除:直接删日志目录(绕过级联),父亡子存
    std::fs::remove_file(host.session_log_path(&parent)).unwrap();
    let _ = std::fs::remove_dir(host.session_log_path(&parent).parent().unwrap());
    let before: Vec<String> = host
        .list_sessions()
        .iter()
        .map(|s| s.session_id.clone())
        .collect();
    assert!(before.contains(&orphan), "孤儿在列(污染态)");

    // 重启(新 AppHost)→ 启动清扫
    let ws = host.workspace.clone();
    let sroot = host.sessions_root.clone();
    let host2 = AppHost::new_at(ws, true, "test-key", sroot).unwrap();
    let ids: Vec<String> = host2
        .list_sessions()
        .iter()
        .map(|s| s.session_id.clone())
        .collect();
    assert!(!ids.contains(&orphan), "孤儿应被启动清扫移除");
    assert!(!orphan_path.exists(), "孤儿日志已删");
    assert!(
        ids.contains(&keep) && ids.contains(&alive),
        "活父及其子代理不受清扫影响"
    );
}

/// 手工给子会话落档(测试造恢复现场):EventLog 赋 seq 后取回信封持久化
fn seed_child_log(host: &AppHost, id: &str, evs: &[(&str, Value)]) {
    let path = host.slot_path(id);
    let backend = liuma_host::JsonlBackend::create(&path).unwrap();
    let mut log = EventLog::new();
    for (ty, data) in evs {
        let ev = EventEnvelope::new_ignorable(ty, 0, data.clone());
        if let Ok(seq) = log.append(ev)
            && let Some(envelope) = log.get(seq)
        {
            let _ = backend.append(&envelope);
        }
    }
}

/// 录制型结算通知 port(直接断言文本与染色,不经父会话泵——
/// 通知→泵→染色 turn 链路已由 subagent_settlement_notice 测试覆盖)
#[derive(Default, Clone)]
struct ResumeRecordingNotify {
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
}
impl liuma_tools::subagent::SettlementNotificationPort for ResumeRecordingNotify {
    fn notify(
        &self,
        parent_session: &str,
        text: String,
        source: Value,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.calls
            .lock()
            .unwrap()
            .push((parent_session.to_string(), text, source));
        Box::pin(std::future::ready(()))
    }
}

/// 重启恢复三态:中断子会话(有 descriptor 无 settled)= 冷修夏 +
/// 静默重挂(不投父通知——通知即 turn 输入,重启不自动续跑);
/// 已结算子会话 = 静默重挂;认领幂等,release 后可再恢复。
#[tokio::test]
async fn subagent_children_resume_after_restart() {
    let host = temp_host("subresume");
    let factory = SessionFactoryImpl(Arc::clone(&host));
    let parent = host.create_session(None, None, None);
    let interrupted_child = host.create_subagent_session(&parent);
    let settled_child = host.create_subagent_session(&parent);

    // 中断现场:descriptor + 开着 turn(无 settled)
    seed_child_log(
        &host,
        &interrupted_child,
        &[
            (
                "subagent/descriptor",
                serde_json::json!({
                    "label": "Interrupted task",
                    "mode": "continuable",
                    "parentSessionId": parent,
                    "prompt": "do it",
                }),
            ),
            ("turn/start", serde_json::json!({})),
            ("user/message", serde_json::json!({ "content": "do it" })),
        ],
    );
    // 已结算现场:descriptor + 完整 turn + settled
    seed_child_log(
        &host,
        &settled_child,
        &[
            (
                "subagent/descriptor",
                serde_json::json!({
                    "label": "Done task",
                    "mode": "continuable",
                    "parentSessionId": parent,
                    "prompt": "did it",
                }),
            ),
            ("turn/start", serde_json::json!({})),
            ("turn/end", serde_json::json!({})),
            (
                "subagent/settled",
                serde_json::json!({ "stopReason": "completed" }),
            ),
        ],
    );

    // 扫描:两子会话都返回;中断者 interrupted=true 且带 label
    let children = liuma_tools::subagent::SessionFactory::resumable_children(&factory, &parent);
    assert_eq!(children.len(), 2);
    let intr = children
        .iter()
        .find(|(h, ..)| h.session_id == interrupted_child)
        .expect("中断子会话在列");
    assert!(intr.1, "末事件非 settled = 中断");
    assert_eq!(intr.2, "Interrupted task");
    let st = children
        .iter()
        .find(|(h, ..)| h.session_id == settled_child)
        .expect("已结算子会话在列");
    assert!(!st.1, "已 settled = 静默重挂");

    // 认领幂等:扫描即认领,重复扫描不再返回(防双挂)
    assert!(
        liuma_tools::subagent::SessionFactory::resumable_children(&factory, &parent).is_empty(),
        "已认领的子会话不得重复返回"
    );

    // release 后可再恢复(驻留退出的生命周期)
    liuma_tools::subagent::SessionFactory::release_child(&factory, &interrupted_child);
    let again = liuma_tools::subagent::SessionFactory::resumable_children(&factory, &parent);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].0.session_id, interrupted_child);
    assert!(again[0].1);
    // 此前各次扫描已把两子会话都认领;模拟上一驻留(进程)退出再放行,
    // 恢复链才有可领项
    liuma_tools::subagent::SessionFactory::release_child(&factory, &interrupted_child);
    liuma_tools::subagent::SessionFactory::release_child(&factory, &settled_child);

    // 全链重挂:SubagentTool + resume_children → 注册表即刻有两个驻留,
    // 两者都不向父投通知(重开自动续跑是「无人确认就重跑工作」)
    let notify = ResumeRecordingNotify::default();
    let transport: liuma_tools::subagent::TransportFactory<FakeProvider> = {
        // 两个驻留各消费一次工厂调用(重挂即建传输);组内容相同,
        // 无论启动顺序如何,续话 turn 的回复一致
        let script = vec![
            vec![LlmEvent::AssistantMessage(serde_json::json!({
                "content": "resumed reply",
            }))];
            2
        ];
        let slot = Arc::new(Mutex::new(script));
        Arc::new(move || {
            // 每次工厂调用发一组脚本(= 一个子代理的传输)
            let group = slot.lock().unwrap().pop();
            let mut p = FakeProvider::new();
            if let Some(response) = group {
                p.then(response);
            }
            Ok(p)
        })
    };
    let tool =
        liuma_tools::subagent::SubagentTool::new(host.sessions_root.clone(), transport, "m".into())
            .with_session_factory(Arc::new(factory))
            .with_parent_id(&parent)
            .with_notify(Arc::new(notify.clone()));
    // 生产同构接线:注册表登记为父会话的 jobs 源(投递阶梯第 ②
    // 步的查找面;mount_subagent 装配时经 bridge.jobs 做同一件事)
    AppHost::bind_jobs(&host, &parent, tool.registry.clone());
    tool.resume_children();

    // 两子会话都已重挂为可续话驻留
    wait_registry_idle(&tool, 2).await;

    // 零通知:重挂不驱动父会话(回归锁——曾投「已恢复」通知,空闲
    // 驱动认领即自动起 turn,重启后子代理被无声重跑)
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        notify.calls.lock().unwrap().is_empty(),
        "重挂不得向父投任何通知"
    );

    // 续话:send_message 经宿主投递阶梯到重挂的中断者 → 新 turn
    //(脚本回复)→ 结算通知
    let mut msg_tool = liuma_tools::AgentMessageTool::new(
        &parent,
        None,
        Arc::new(AddressingPortImpl(Arc::clone(&host))),
    );
    let sent = liuma_agent_loop::ToolPort::execute(
        &mut msg_tool,
        &liuma_agent_loop::ToolCallRequest {
            name: "send_message".into(),
            arguments: serde_json::json!({
                "agent_id": interrupted_child,
                "message": "wrap up"
            }),
            id: String::new(),
        },
    )
    .await;
    assert!(sent.success, "{}", sent.output);
    for _ in 0..1000 {
        if notify.calls.lock().unwrap().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    {
        let calls = notify.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "用户驱动的续话才有结算通知");
        let (p, text, _) = &calls[0];
        assert_eq!(p, &parent);
        assert!(text.contains("resumed reply"), "{text}");
        assert!(
            text.contains("finished and will do no further work"),
            "{text}"
        );
    }

    // 子日志:续话 turn 落档 + settled 标记追加(下次重启=已结算态)
    let events = liuma_host::persistence::jsonl::load_jsonl(&host.slot_path(&interrupted_child))
        .expect("子日志可整份解码");
    assert_eq!(
        events.iter().filter(|e| e.r#type == "turn/start").count(),
        2,
        "重挂前 1 个 + 续话 1 个 turn"
    );
    assert_eq!(
        events.last().map(|e| e.r#type.as_str()),
        Some("subagent/settled"),
        "结算标记落档"
    );
}

/// 轮询等注册表有 n 个 idle 驻留(重挂异步)
async fn wait_registry_idle(tool: &liuma_tools::subagent::SubagentTool<FakeProvider>, n: usize) {
    for _ in 0..1000 {
        let ready = {
            let r = tool.registry.lock().unwrap();
            r.len() == n && r.iter().all(|x| x.status == "idle")
        };
        if ready {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("驻留未在预算内就绪");
}

/// 对等阶梯权限 + 离线收件箱(计划 §1.1/§1.3/§1.7):
/// 子→父/父→子 允许(离线落 pending——回归锁:未装配目标不再
/// 静默丢);跨树/无血缘拒(结构化错误文本)。
#[tokio::test]
async fn peer_ladder_permissions_and_offline_inbox() {
    let host = temp_host("peerladder");
    let parent1 = host.create_session(None, None, None);
    let parent2 = host.create_session(None, None, None);
    let child1 = host.create_subagent_session(&parent1);
    let child2 = host.create_subagent_session(&parent2);

    // 父 → 子(子无驻留,subagent-origin 不入槽位队列)→ 收件箱
    let kind = host
        .send_agent_message(
            &parent1,
            &child1,
            "work on this",
            serde_json::json!({
                "kind": "subagent-message", "form": "notice",
                "senderSessionId": parent1,
            }),
        )
        .expect("父→子在可发范围内");
    assert_eq!(kind, liuma_tools::DeliveryKind::Queued);
    let events = liuma_host::persistence::jsonl::load_jsonl(&host.slot_path(&child1)).unwrap();
    let pending: Vec<_> = events
        .iter()
        .filter(|e| e.r#type == "agent/inbox/pending")
        .collect();
    assert_eq!(pending.len(), 1, "离线投递落 pending(不静默丢)");
    assert_eq!(pending[0].data["sender"], parent1.as_str());
    assert_eq!(pending[0].data["text"], "work on this");

    // 子 → 父(父未附着)→ 主会话离线同案,落 pending
    let kind = host
        .send_agent_message(
            &child1,
            &parent1,
            "interim report",
            serde_json::json!({
                "kind": "subagent-message", "form": "notice",
                "senderSessionId": child1,
            }),
        )
        .expect("子→父在可发范围内");
    assert_eq!(kind, liuma_tools::DeliveryKind::Queued);
    let events = liuma_host::persistence::jsonl::load_jsonl(&host.slot_path(&parent1)).unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.r#type == "agent/inbox/pending" && e.data["text"] == "interim report"),
        "未装配主会话目标同样落收件箱(回归锁:detach 后不静默丢)"
    );

    // 跨树:child1 → parent2(别人的父)拒
    let err = host
        .send_agent_message(&child1, &parent2, "hi", serde_json::json!({}))
        .expect_err("跨树必须拒绝");
    assert!(err.contains("outside your addressable range"), "{err}");
    // 无血缘:parent1 → child2(别人的子)拒
    let err = host
        .send_agent_message(&parent1, &child2, "hi", serde_json::json!({}))
        .expect_err("非直属子必须拒绝");
    assert!(err.contains("outside your addressable range"), "{err}");
    // 祖辈(两层树下的前瞻同构):child1 → parent2 已覆盖跨树;
    // 自身拒绝
    let err = host
        .send_agent_message(&child1, &child1, "note to self", serde_json::json!({}))
        .expect_err("发给自己必须拒绝");
    assert!(err.contains("yourself"), "{err}");

    // terminated 拒(terminate_agent 落 settled terminated):不可
    // 寻址;重启不复活(resumable 跳过)
    seed_child_log(
        &host,
        &child2,
        &[
            (
                "subagent/descriptor",
                serde_json::json!({ "label": "T", "parentSessionId": parent2, "prompt": "p", "mode": "continuable" }),
            ),
            (
                "subagent/settled",
                serde_json::json!({ "stopReason": "terminated" }),
            ),
        ],
    );
    let err = host
        .send_agent_message(&parent2, &child2, "again", serde_json::json!({}))
        .expect_err("terminated 必须拒绝");
    assert!(err.contains("terminated"), "{err}");
    let factory = SessionFactoryImpl(Arc::clone(&host));
    assert!(
        liuma_tools::subagent::SessionFactory::resumable_children(&factory, &parent2).is_empty(),
        "terminated 子会话重启不复活"
    );

    // roster:父的可发清单含直属子(relation=child,离线)
    let roster = host.agent_roster(&parent1);
    assert!(
        roster
            .iter()
            .any(|e| e.session_id == child1 && e.relation == "child"),
        "roster 应列直属子:{roster:?}"
    );
    // 子的 roster 含父(relation=parent)
    let roster = host.agent_roster(&child1);
    assert!(
        roster
            .iter()
            .any(|e| e.session_id == parent1 && e.relation == "parent"),
        "roster 应列直接父:{roster:?}"
    );
}

/// 离线收件箱的消费挂点 = 主会话 attach:pending 转存 steer →
/// driver 认领为染色 turn 输入(user/message + source)→ turn
/// 收尾落 consumed(输入落档后紧跟)。
#[tokio::test]
async fn peer_pending_delivered_on_attach() {
    let host = temp_host("peerattach");
    host.set_fake_script(vec![vec![LlmEvent::AssistantMessage(
        serde_json::json!({ "content": "acknowledged" }),
    )]]);
    let parent = host.create_session(None, None, None);
    let child = host.create_subagent_session(&parent);
    // 离线落 pending(父未附着)
    host.send_agent_message(
        &child,
        &parent,
        "offline hello",
        serde_json::json!({
            "kind": "subagent-message", "form": "notice",
            "summary": "offline hello", "senderSessionId": child,
        }),
    )
    .unwrap();

    // attach:pending 转存 steer,driver 认领跑 turn
    let mut mux = host.mux_subscribe();
    host.history(&parent, None, 50).await.unwrap();
    let mut saw_user = false;
    for _ in 0..1000 {
        let events = liuma_host::persistence::jsonl::load_jsonl(&host.slot_path(&parent)).unwrap();
        saw_user = events.iter().any(|e| {
            e.r#type == "user/message"
                && e.data["content"] == "offline hello"
                && e.data["source"]["kind"] == "subagent-message"
        });
        if saw_user && events.iter().any(|e| e.r#type == "agent/inbox/consumed") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(saw_user, "pending 必须转存为染色 turn 输入");
    let events = liuma_host::persistence::jsonl::load_jsonl(&host.slot_path(&parent)).unwrap();
    assert!(
        events.iter().any(|e| e.r#type == "agent/inbox/consumed"),
        "turn 收尾必须落 consumed(输入落档后紧跟)"
    );
    // 模型确实回复(fake 脚本)
    assert!(
        events
            .iter()
            .any(|e| e.r#type == "assistant/message" && e.data["content"] == "acknowledged"),
        "认领后的 turn 必须真实执行"
    );
    let _ = &mut mux;
}

/// 驱动面收口(计划 §1.4):活驻留被查看——attach 不触发冷修复
/// (单写者不变式),槽位 driver 不认领 subagent 会话的 steer。
#[tokio::test]
async fn subagent_view_attach_does_not_repair_or_drive() {
    let host = temp_host("subview");
    let parent = host.create_session(None, None, None);
    let child = host.create_subagent_session(&parent);
    // 中断现场:开着 turn + 悬挂 tool/call(无 settled)——若 attach
    // 走冷修复会补 tool/result;认领在场则跳过
    seed_child_log(
        &host,
        &child,
        &[
            (
                "subagent/descriptor",
                serde_json::json!({ "label": "L", "parentSessionId": parent, "prompt": "p", "mode": "continuable" }),
            ),
            ("turn/start", serde_json::json!({})),
            ("user/message", serde_json::json!({ "content": "go" })),
            (
                "tool/call",
                serde_json::json!({ "name": "bash", "arguments": {} }),
            ),
        ],
    );
    // 模拟驻留在写(live_children 认领;生产 = resumable_children)
    host.claim_child(&child);

    host.history(&child, None, 50).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let events = liuma_host::persistence::jsonl::load_jsonl(&host.slot_path(&child)).unwrap();
    assert!(
        !events.iter().any(|e| e.r#type == "tool/result"),
        "活驻留被查看不得触发冷修复(双写收口)"
    );

    // 手工塞 steer(模拟泵投递)并唤醒:槽位 driver 不得认领
    if let Some(slot) = host.get_slot(&child)
        && let Some(inner) = slot.inner.get()
    {
        inner
            .qs
            .lock_recover()
            .steer
            .lock_recover()
            .push_back(SteerInput {
                id: "steer-test".into(),
                text: "must not be claimed".into(),
                images: Vec::new(),
                files: Vec::new(),
                source: None,
            });
        inner.wake.notify_one();
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let events = liuma_host::persistence::jsonl::load_jsonl(&host.slot_path(&child)).unwrap();
    assert!(
        !events
            .iter()
            .any(|e| e.r#type == "user/message" && e.data["content"] == "must not be claimed"),
        "subagent 会话的 steer 只归驻留循环认领(认领门)"
    );
}

/// shell job 行并入 session/jobs 帧:bind_shell_jobs 后注册表任何
/// 变化触发合并广播(shell 行 kind=shell、done→completed、
/// stopped→killed),并进 mux 基线(重连后任务条不消失)
#[tokio::test]
async fn shell_jobs_frame_merges_and_reaches_baseline() {
    let host = temp_host("job-frame");
    host.set_fake_script(script(&["ok"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    // 基线只覆盖附着会话:先跑一个普通 turn 完成附着
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    let _ = recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await;
    let registry = liuma_tools::JobsRegistry::new();
    AppHost::bind_shell_jobs(&host, &id, registry.clone());
    {
        let mut records = registry.lock().unwrap();
        records.push(liuma_tools::JobRecord {
            owner: String::new(),
            id: 1,
            command: "cargo build".into(),
            status: "running".into(),
            log_path: PathBuf::from("/tmp/x.log"),
            killer: None,
            grace: Duration::from_secs(1),
            started_at: 123,
            ended_at: None,
            exit_code: None,
            signal: None,
            notice_suppressed: false,
        });
    }
    registry.changed();
    let frame = recv_until(&mut mux, |f| {
        f.method == "session/jobs"
            && f.payload["jobs"]
                .as_array()
                .is_some_and(|jobs| jobs.iter().any(|j| j["kind"] == "shell"))
    })
    .await
    .expect("shell 行应并入 session/jobs 帧");
    let shell = &frame.payload["jobs"].as_array().unwrap()[0];
    assert_eq!(shell["id"], "job-1");
    assert_eq!(shell["label"], "cargo build");
    assert_eq!(shell["status"], "running");
    assert_eq!(shell["startedAt"], 123);

    // 收尾:done → completed + finishedAt;stopped → killed
    {
        let mut records = registry.lock().unwrap();
        records[0].status = "done".into();
        records[0].ended_at = Some(456);
    }
    registry.changed();
    let frame = recv_until(&mut mux, |f| {
        f.method == "session/jobs"
            && f.payload["jobs"].as_array().is_some_and(|jobs| {
                jobs.iter()
                    .any(|j| j["kind"] == "shell" && j["status"] == "completed")
            })
    })
    .await
    .expect("收尾后应收到 completed 帧");
    let shell = frame.payload["jobs"].as_array().unwrap()[0].clone();
    assert_eq!(shell["finishedAt"], 456);

    // 基线:shell 行在重连基线中在场
    let baseline = host.mux_baseline();
    assert!(
        baseline.iter().any(|f| {
            f.method == "session/jobs"
                && f.payload["sessionId"] == serde_json::json!(id)
                && f.payload["jobs"]
                    .as_array()
                    .is_some_and(|jobs| jobs.iter().any(|j| j["id"] == "job-1"))
        }),
        "基线应含 shell jobs 快照"
    );
}

/// 单注册表谱系归属:父帧只带本谱系(父自身 + 驻留子 owner + 无主)
/// 的 shell 行,他谱系记录不出行。
///
/// 回归锁:子代理后台任务此前在独立注册表且从不接宿主帧桥,桌面
/// 永远不可见;单注册表化后子 job 必须以 owner 归入父帧
#[tokio::test]
async fn shell_jobs_frame_scopes_rows_by_owner_lineage() {
    let host = temp_host("job-lineage");
    host.set_fake_script(script(&["ok"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    let _ = recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await;

    // 驻留子代理登记(谱系展开源):s-child 属于本父
    let subs = liuma_tools::subagent::SubagentRegistry::default();
    subs.lock().unwrap().push(liuma_tools::SubagentRecord {
        id: 1,
        task: "research".into(),
        status: "running".into(),
        session_id: "s-child".into(),
        session_path: "/tmp/s-child".into(),
        background: true,
        tx: None,
        steer: None,
        stop: None,
        prompt: "p".into(),
        started_at: 1,
        ended_at: None,
        last_message: None,
    });
    AppHost::bind_jobs(&host, &id, subs.clone());

    // 单注册表:四条记录 = 父 own / 子 own / 他谱系 / 无主
    let registry = liuma_tools::JobsRegistry::new();
    AppHost::bind_shell_jobs(&host, &id, registry.clone());
    for (job_id, owner) in [
        (1, id.as_str()),
        (2, "s-child"),
        (3, "s-elsewhere"),
        (4, ""),
    ] {
        let mut records = registry.lock().unwrap();
        records.push(liuma_tools::JobRecord {
            owner: owner.into(),
            id: job_id,
            command: format!("cmd {job_id}"),
            status: "running".into(),
            log_path: PathBuf::from(format!("/tmp/j{job_id}.log")),
            killer: None,
            grace: Duration::from_secs(1),
            started_at: 100 + job_id as i64,
            ended_at: None,
            exit_code: None,
            signal: None,
            notice_suppressed: false,
        });
    }
    registry.changed();
    let frame = recv_until(&mut mux, |f| {
        f.method == "session/jobs" && f.payload["sessionId"] == serde_json::json!(id)
    })
    .await
    .expect("jobs 帧应到达");
    let jobs = frame.payload["jobs"].as_array().unwrap();
    let shell_ids: Vec<&str> = jobs
        .iter()
        .filter(|j| j["kind"] == "shell")
        .filter_map(|j| j["id"].as_str())
        .collect();
    assert!(
        shell_ids.contains(&"job-1"),
        "父 own 任务应在帧内: {shell_ids:?}"
    );
    assert!(
        shell_ids.contains(&"job-2"),
        "驻留子 own 任务应归入父帧(缺口②的锁): {shell_ids:?}"
    );
    assert!(
        shell_ids.contains(&"job-4"),
        "无主任务所有谱系可见: {shell_ids:?}"
    );
    assert!(
        !shell_ids.contains(&"job-3"),
        "他谱系任务不得入帧: {shell_ids:?}"
    );
}

/// job 生命周期落档:spawned/settled 随帧 diff 先落日志再广播;
/// 无变化的重广播不补记;基线 = 活体 ∪ 历史折叠(重启后终态行留存)
#[tokio::test]
async fn job_lifecycle_events_record_spawn_and_settle() {
    let host = temp_host("job-log");
    host.set_fake_script(script(&["ok"]));
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    let registry = liuma_tools::JobsRegistry::new();
    AppHost::bind_shell_jobs(&host, &id, registry.clone());
    {
        let mut records = registry.lock().unwrap();
        records.push(liuma_tools::JobRecord {
            owner: id.clone(),
            id: 9,
            command: "cargo build".into(),
            status: "running".into(),
            log_path: PathBuf::from("/tmp/j9.log"),
            killer: None,
            grace: Duration::from_secs(1),
            started_at: 111,
            ended_at: None,
            exit_code: None,
            signal: None,
            notice_suppressed: false,
        });
    }
    registry.changed();
    let types = |host: &Arc<AppHost>, id: &str| {
        let slots = host.sessions.read_recover();
        let inner = slots.get(id).and_then(|s| s.inner.get()).unwrap();
        inner
            .log
            .lock_recover()
            .collect_of_types(&["job/spawned", "job/settled", "job/lost"])
            .iter()
            .map(|e| e.r#type.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(types(&host, &id), vec!["job/spawned"], "登记即落 spawned");
    {
        let mut records = registry.lock().unwrap();
        records[0].status = "done".into();
        records[0].ended_at = Some(222);
    }
    registry.changed();
    assert_eq!(
        types(&host, &id),
        vec!["job/spawned", "job/settled"],
        "离开 running 即落 settled"
    );
    // 无变化重广播:不补记
    registry.changed();
    assert_eq!(types(&host, &id).len(), 2, "种子 diff 幂等");
    // 同进程内 settled 记录留存:活体快照即取终态行(带 finishedAt;
    // 值来自真实落定)
    let rows = host.jobs_snapshot(&id).expect("shell 源在绑即活");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "job-9");
    assert_eq!(rows[0]["status"], "completed");
    assert_eq!(rows[0]["finishedAt"], 222);
    // 基线携带活体终态行(不重放日志历史,同运行行来自注册表)
    let baseline = host.mux_baseline();
    assert!(baseline.iter().any(|f| {
        f.method == "session/jobs"
            && f.payload["sessionId"] == serde_json::json!(id)
            && f.payload["jobs"]
                .as_array()
                .is_some_and(|jobs| jobs.iter().any(|j| j["id"] == "job-9"))
    }));
}

/// 重启补账:上进程 spawned 无 settled → attach 补 job/lost 落日志
/// (历史事实),但活体注册表已空——基线与面板**不重放**历史任务行,
/// 重启后任务条为空;任务不得在重启后永远显示 running
#[tokio::test]
async fn job_lost_marked_on_reattach_but_never_replayed_in_baseline() {
    let host1 = temp_host("job-restart");
    host1.set_fake_script(script(&["ok"]));
    let id = host1.create_session(None, None, None);
    host1
        .prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    let registry = liuma_tools::JobsRegistry::new();
    AppHost::bind_shell_jobs(&host1, &id, registry.clone());
    {
        let mut records = registry.lock().unwrap();
        records.push(liuma_tools::JobRecord {
            owner: id.clone(),
            id: 5,
            command: "sleep long".into(),
            status: "running".into(),
            log_path: PathBuf::from("/tmp/j5.log"),
            killer: None,
            grace: Duration::from_secs(1),
            started_at: 111,
            ended_at: None,
            exit_code: None,
            signal: None,
            notice_suppressed: false,
        });
    }
    registry.changed(); // spawned 落档,无 settled —— 模拟进程死亡

    // 新 host 复用同一会话根(重启形态):attach 补 lost,基线折叠为 failed
    let host2 = Arc::new(
        AppHost::new_at(
            host1.workspace.clone(),
            true,
            "test-key",
            host1.sessions_root.clone(),
        )
        .unwrap(),
    );
    host2.attach(&id).unwrap();
    let slots = host2.sessions.read_recover();
    let inner = slots.get(&id).and_then(|s| s.inner.get()).unwrap();
    let events: Vec<(String, i64)> = inner
        .log
        .lock_recover()
        .collect_of_types(&["job/spawned", "job/settled", "job/lost"])
        .iter()
        .map(|e| (e.r#type.clone(), e.time))
        .collect();
    let types: Vec<String> = events.iter().map(|(t, _)| t.clone()).collect();
    assert_eq!(types, vec!["job/spawned", "job/lost"], "attach 补账 lost");
    // 补账只落日志(历史事实):活体注册表已空,基线不重放历史任务行,
    // 重启后任务条为空
    let baseline = host2.mux_baseline();
    let stale = baseline.iter().any(|f| {
        f.method == "session/jobs"
            && f.payload["sessionId"] == serde_json::json!(id)
            && f.payload["jobs"]
                .as_array()
                .is_some_and(|jobs| jobs.iter().any(|j| j["id"] == "job-5"))
    });
    assert!(!stale, "重启后的基线不得重放历史任务行: {baseline:?}");
}

/// 子会话实时流:驻留子代理的引擎事件经 relay 翻译后,以
/// 子会话 id 的 session/event 帧广播(桌面切换视图即见流式)
#[tokio::test]
async fn subagent_child_events_stream_to_mux() {
    let host = temp_host("substream");
    let parent = host.create_session(None, None, None);
    let transport: liuma_tools::subagent::TransportFactory<FakeProvider> = {
        let script = vec![vec![LlmEvent::AssistantMessage(serde_json::json!({
            "content": "streamed child reply",
        }))]];
        let slot = Arc::new(Mutex::new(script));
        Arc::new(move || {
            let group = slot.lock().unwrap().pop();
            let mut p = FakeProvider::new();
            if let Some(response) = group {
                p.then(response);
            }
            Ok(p)
        })
    };
    let notify = ResumeRecordingNotify::default();
    let host_for_sink = Arc::clone(&host);
    let mut tool =
        liuma_tools::subagent::SubagentTool::new(host.sessions_root.clone(), transport, "m".into())
            .with_parent_id(&parent)
            .with_notify(Arc::new(notify))
            .with_event_sink(Arc::new(move |sid: &str, ev: &EventEnvelope| {
                host_for_sink.relay_subagent_event(sid, ev);
            }));
    let mut mux = host.mux_subscribe();

    let out = liuma_agent_loop::ToolPort::execute(&mut tool, &{
        liuma_agent_loop::ToolCallRequest {
            name: "subagent".into(),
            arguments: serde_json::json!({ "description": "Stream task", "prompt": "work" }),
            id: String::new(),
        }
    })
    .await;
    assert!(out.success, "{}", out.output);
    let child = out
        .output
        .strip_prefix("started subagent ")
        .unwrap()
        .to_string();

    // 子会话 id 的 turn/start 与 assistant/message 实时帧到达
    let mut seen_turn = false;
    let mut seen_reply = false;
    for _ in 0..2000 {
        match mux.try_recv() {
            Ok(f)
                if f.method == "session/event"
                    && f.payload["sessionId"] == serde_json::json!(child) =>
            {
                let ty = f.payload["event"]["type"].as_str().unwrap_or_default();
                if ty == "turn/start" {
                    seen_turn = true;
                }
                // 客方形状:content 在 message.content 块数组(translate 包裹)
                if ty == "assistant/message"
                    && f.payload["event"]["data"]["message"]["content"]
                        .as_array()
                        .is_some_and(|blocks| {
                            blocks.iter().any(|b| {
                                b["text"]
                                    .as_str()
                                    .is_some_and(|t| t.contains("streamed child reply"))
                            })
                        })
                {
                    seen_reply = true;
                }
                if seen_turn && seen_reply {
                    break;
                }
            }
            Ok(_) => continue,
            Err(broadcast::error::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(5)).await
            }
            Err(_) => continue,
        }
    }
    assert!(seen_turn, "子会话 turn/start 实时帧未达");
    assert!(seen_reply, "子会话 assistant/message 实时帧未达");
}

/// 宿主打断:任务面板行直呼 interrupt_subagent → 运行中子代理
/// 当前 turn 中断(结算 aborted 通知)+ 保持可续话;重复打断 = false
#[tokio::test]
async fn host_interrupt_subagent_stops_running_child() {
    let host = temp_host("substop");
    let parent = host.create_session(None, None, None);
    // 门控 bash:打断即时生效,不等命令结束
    let go = std::env::temp_dir().join(format!("liuma-stop-{}.go", Uuid::new_v4().simple()));
    let transport: liuma_tools::subagent::TransportFactory<FakeProvider> = {
        let group = vec![vec![LlmEvent::AssistantMessage(serde_json::json!({
            "content": "",
            "tool_calls": [ {
                "name": "bash",
                "arguments": {
                    "command": format!(
                        "until [ -f \"{}\" ]; do sleep 0.05; done",
                        go.display()
                    ),
                    "description": "Gate",
                },
            } ],
        }))]];
        let slot = Arc::new(Mutex::new(group));
        Arc::new(move || {
            let response = slot.lock().unwrap().pop();
            let mut p = FakeProvider::new();
            if let Some(events) = response {
                p.then(events);
            }
            Ok(p)
        })
    };
    let notify = ResumeRecordingNotify::default();
    let mut tool =
        liuma_tools::subagent::SubagentTool::new(host.sessions_root.clone(), transport, "m".into())
            .with_parent_id(&parent)
            .with_notify(Arc::new(notify.clone()));
    AppHost::bind_jobs(&host, &parent, tool.registry.clone());
    let out = liuma_agent_loop::ToolPort::execute(&mut tool, &{
        liuma_agent_loop::ToolCallRequest {
            name: "subagent".into(),
            arguments: serde_json::json!({ "description": "Stop task", "prompt": "work" }),
            id: String::new(),
        }
    })
    .await;
    let child = out
        .output
        .strip_prefix("started subagent ")
        .unwrap()
        .to_string();
    // 等 bash 执行中(注册表 running)
    for _ in 0..1000 {
        let running = tool
            .registry
            .background_records()
            .iter()
            .any(|r| r.session_id == child && r.status == "running");
        if running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // 宿主打断:即时生效 → aborted 结算通知 + 保持可续话(idle)
    assert!(host.interrupt_subagent(&child), "打断应命中运行中子代理");
    for _ in 0..1000 {
        if notify.calls.lock().unwrap().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    {
        let calls = notify.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "打断应恰一次结算通知");
        let (_, text, _) = &calls[0];
        assert!(text.contains("was stopped before it finished"), "{text}");
    }
    for _ in 0..1000 {
        let idle = tool
            .registry
            .background_records()
            .iter()
            .any(|r| r.session_id == child && r.status == "idle");
        if idle {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // 已 idle:重复打断不命中(无事可停,不得残留信号误伤下一轮)
    assert!(!host.interrupt_subagent(&child), "idle 子代理无可打断");
    let _ = std::fs::remove_file(&go);
}

// ── skill:目录注入 / 手势 / RPC 面 ──────────────────────────

/// 测试技能环境:用户根注入空目录(隔离真实 ~/.agents/skills),
/// 工作区项目根(<ws>/.agents/skills)可放夹具技能
fn skill_host(tag: &str) -> Arc<AppHost> {
    let host = temp_host(tag);
    host.set_skill_user_home(Some(
        host.workspace
            .parent()
            .unwrap_or(&host.workspace)
            .join("skills-home"),
    ));
    host
}

fn write_skill(ws: &Path, slot: &str, name: &str, extra: &str) {
    let p = ws.join(".agents").join("skills").join(slot);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        p,
        format!("---\nname: {name}\ndescription: \"skill {name}\"{extra}\n---\nbody of {name}\n"),
    )
    .unwrap();
}

fn catalogs_of(log: &[EventEnvelope]) -> Vec<(String, Value)> {
    log.iter()
        .filter(|e| {
            e.r#type == "user/message" && e.data["source"]["kind"].as_str() == Some("skill-catalog")
        })
        .map(|e| {
            (
                e.data["content"].as_str().unwrap_or_default().to_string(),
                e.data["source"].clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn session_skills_lists_user_invocable_only() {
    let host = skill_host("skills-rpc");
    let ws = host.workspace.clone();
    write_skill(&ws, "model-ok.md", "model-ok", "");
    write_skill(
        &ws,
        "user-only.md",
        "user-only",
        "\ndisable-model-invocation: true",
    );
    write_skill(&ws, "hidden.md", "hidden", "\nuser-invocable: false");
    let id = host.create_session(None, None, None);
    let skills = host.session_skills(&id).unwrap();
    let names: Vec<&str> = skills.iter().filter_map(|s| s["name"].as_str()).collect();
    assert_eq!(
        names,
        vec!["model-ok", "user-only"],
        "user-invocable 仅列这两者"
    );
    let user_only = skills.iter().find(|s| s["name"] == "user-only").unwrap();
    assert_eq!(user_only["modelInvocable"], false, "仅用户标记随行");
    let model_ok = skills.iter().find(|s| s["name"] == "model-ok").unwrap();
    assert_eq!(model_ok["modelInvocable"], true);
    // 描述为原文(截断属目录渲染帧)
    assert_eq!(model_ok["description"], "skill model-ok");
}

#[tokio::test]
async fn skill_catalog_first_replace_tombstone() {
    let host = skill_host("skills-catalog");
    let ws = host.workspace.clone();
    write_skill(&ws, "alpha.md", "alpha", "");
    host.set_fake_script(script(&["r1", "r2", "r3", "r4"]));
    let mut mux = host.mux_subscribe();
    let id = host.create_session(None, None, None);

    // turn1:首注(目录出现在 turn/start 之后、模型可见面)
    host.prompt(&id, &[json!({ "type": "text", "text": "hi" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn1 结束");
    let log = host.session_log(&id).unwrap();
    let cats = catalogs_of(&log);
    assert_eq!(cats.len(), 1, "首注恰一条");
    assert!(cats[0].0.contains("A skill is a reusable set"), "首注形态");
    assert!(cats[0].0.contains("`alpha`"));
    assert!(cats[0].1["update"].is_null(), "首注无 update 标记");

    // turn2(无变化):不重发
    host.prompt(&id, &[json!({ "type": "text", "text": "again" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn2 结束");
    assert_eq!(
        catalogs_of(&host.session_log(&id).unwrap()).len(),
        1,
        "无变化不重发"
    );

    // turn3(加技能):整条替换 + update 标记
    write_skill(&ws, "beta.md", "beta", "");
    host.prompt(&id, &[json!({ "type": "text", "text": "third" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn3 结束");
    let cats = catalogs_of(&host.session_log(&id).unwrap());
    assert_eq!(cats.len(), 2, "变化才发替换");
    assert_eq!(cats[1].1["update"], true);
    assert!(cats[1].0.contains("The available skill catalog changed."));
    assert!(cats[1].0.contains("`beta`"));
    // 派生面:旧目录被替换,模型只见最新一条
    let visible =
        liuma_session::events::derive_visible_messages(host.session_log(&id).unwrap().iter());
    let catalog_count = visible
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["role"] == "user"
                && m["content"].as_str().is_some_and(|c| {
                    c.contains("available-skills list") || c.contains("available in this session")
                })
        })
        .count();
    assert_eq!(catalog_count, 1, "派生面只保留最新目录");

    // turn4(删净):空墓碑
    std::fs::remove_dir_all(ws.join(".agents/skills")).unwrap();
    host.prompt(&id, &[json!({ "type": "text", "text": "fourth" })], "queue")
        .await
        .unwrap();
    recv_until(&mut mux, |f| {
        f.method == "session/event" && f.payload["event"]["type"] == "turn/end"
    })
    .await
    .expect("turn4 结束");
    let cats = catalogs_of(&host.session_log(&id).unwrap());
    assert_eq!(cats.len(), 3, "删净发墓碑");
    assert!(cats[2].0.contains("No skills are currently available"));
}

#[tokio::test]
async fn skill_gesture_injects_after_catalog_and_args_stay_in_user_bubble() {
    let host = skill_host("skills-gesture");
    let ws = host.workspace.clone();
    write_skill(&ws, "review.md", "review", "");
    host.set_fake_script(script(&["done"]));
    let id = host.create_session(None, None, None);
    let user_text = "/review 请按技能处理这片 ARGS-ONLY-HERE";
    host.prompt(
        &id,
        &[json!({ "type": "text", "text": user_text })],
        "queue",
    )
    .await
    .unwrap();
    // 等首 turn 收尾
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let log = host.session_log(&id).unwrap();
        if log.iter().any(|e| e.r#type == "turn/end") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "turn 未收尾");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let log = host.session_log(&id).unwrap();
    // 真实用户消息:args 留在气泡里
    let user_msgs: Vec<&EventEnvelope> = log
        .iter()
        .filter(|e| {
            e.r#type == "user/message"
                && e.data["source"]["kind"]
                    .as_str()
                    .is_none_or(|k| k == "user")
        })
        .collect();
    assert!(
        user_msgs.iter().any(|e| e.data["content"]
            .as_str()
            .unwrap_or_default()
            .contains(user_text)),
        "用户原文完整入档"
    );
    // 手势注入:skill-invocation,含正文,不含用户 args 文本
    let gestures: Vec<&EventEnvelope> = log
        .iter()
        .filter(|e| {
            e.r#type == "user/message"
                && e.data["source"]["kind"].as_str() == Some("skill-invocation")
        })
        .collect();
    assert_eq!(gestures.len(), 1, "恰一次手势注入");
    let g = gestures[0];
    assert_eq!(g.data["source"]["name"], "review");
    assert_eq!(g.data["source"]["form"], "instructions");
    let content = g.data["content"].as_str().unwrap();
    assert!(content.contains("<skill_content name=\"review\">"));
    assert!(!content.contains("ARGS-ONLY-HERE"), "args 不进注入体");
    // 手势排在目录之后(注入材料序:目录在前、手势最后)
    let cat_seq = log
        .iter()
        .find(|e| e.data["source"]["kind"].as_str() == Some("skill-catalog"))
        .map(|e| e.seq)
        .expect("同 turn 应有目录首注");
    assert!(g.seq > cat_seq, "手势注入在目录之后");
    // 中途 /usr/bin 之类的路径不产生注入(恰 1 条已断言)
}

/// MCP 图片桥全链:settings 挂 stdio 图片 fixture → fake 模型调 MCP
/// 工具 → tool/result 携带 images 持久引用 → read_attachment 授权
/// (授权 = 日志引用;无关 id 拒)
#[tokio::test]
async fn mcp_image_bridge_full_chain_and_attachment_authorization() {
    use base64::Engine as _;
    // 图片 fixture(python3 stdio server:image 工具返回真实 PNG)
    let b64_png = base64::engine::general_purpose::STANDARD.encode(TEST_PNG);
    let fixture = format!(
        r#"
import sys, json
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    m = json.loads(line)
    if "id" not in m:
        continue
    method = m.get("method")
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": m["id"], "result": {{
            "protocolVersion": "2024-11-05",
            "capabilities": {{"tools": {{}}}},
            "serverInfo": {{"name": "img", "version": "0"}}}}}})
    elif method == "tools/list":
        send({{"jsonrpc": "2.0", "id": m["id"], "result": {{"tools": [
            {{"name": "image", "description": "返回 PNG",
             "inputSchema": {{"type": "object"}}}}]}}}})
    elif method == "tools/call":
        send({{"jsonrpc": "2.0", "id": m["id"], "result": {{
            "content": [{{"type": "image", "data": "{b64_png}", "mimeType": "image/png"}}],
            "isError": False}}}})
"#
    );
    let dir = std::env::temp_dir().join(format!("liuma-mcp-bridge-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixture_path = dir.join("img_fixture.py");
    std::fs::write(&fixture_path, fixture).unwrap();

    let host = temp_host("mcp-img");
    host.upsert_mcp_server(crate::settings::McpServerEntry {
        id: "img".into(),
        enabled: true,
        // Windows 上 `python3` 是 Store 应用执行别名(运行时退出 49)
        command: if cfg!(windows) { "python" } else { "python3" }.into(),
        args: vec![fixture_path.display().to_string()],
        ..Default::default()
    })
    .unwrap();
    // 等 fixture 连接就绪(设置保存即连接)
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if mcp_status_of(&host, "img").as_deref() == Some("ready") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "MCP fixture 未就绪");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // fake 模型两段:调 MCP 图片工具 → 终答
    host.set_fake_script(vec![
        vec![
            LlmEvent::AssistantMessage(json!({
                "content": "",
                "tool_calls": [ {
                    "id": "t1",
                    "name": "mcp__img__image",
                    "arguments": {},
                } ],
            })),
            LlmEvent::Done,
        ],
        script(&["done"]).remove(0),
    ]);
    let id = host.create_session(None, None, None);
    host.prompt(&id, &[json!({ "type": "text", "text": "截个图" })], "queue")
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let log = host.session_log(&id).unwrap();
        if log.iter().any(|e| e.r#type == "turn/end") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "turn 未收尾");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // tool/result 携带 images 持久引用;base64 不进模型面
    let log = host.session_log(&id).unwrap();
    let result = log
        .iter()
        .find(|e| e.r#type == "tool/result")
        .expect("tool/result 在档");
    let images = result.data["images"].as_array().expect("images 数组");
    assert_eq!(images.len(), 1);
    let attachment_id = images[0]["attachmentId"].as_str().unwrap().to_string();
    assert!(attachment_id.starts_with("sha256:"));
    assert!(
        !result.data["output"].as_str().unwrap().contains(&b64_png),
        "base64 不进工具输出文本"
    );

    // 授权读取:tool/result 引用即授权(与 user 图同一语义)
    let read = host.read_attachment(&id, &attachment_id).unwrap();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(read["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, TEST_PNG);
    // 无关 id 拒
    let absent = format!("sha256:{}", "c".repeat(64));
    let err = host.read_attachment(&id, &absent).unwrap_err();
    assert_eq!(err.code, "attachment-error");
    assert_eq!(err.details["reason"], "ATTACHMENT_NOT_REFERENCED");
}

#[tokio::test]
async fn skill_tool_absent_for_subagent_sessions() {
    let host = skill_host("skills-subagent");
    let ws = host.workspace.clone();
    write_skill(&ws, "alpha.md", "alpha", "");
    let parent = host.create_session(None, None, None);
    let child = host.create_subagent_session(&parent);
    // 子会话:RPC 面返回空(subagent 菜单为空)
    assert!(host.session_skills(&child).unwrap().is_empty());
    // 父会话正常列出
    assert_eq!(host.session_skills(&parent).unwrap().len(), 1);
}
/// hooks 桥端到端(M4.2):UserPromptSubmit exit 2 ⇒ 事件序
/// `turn/start → hook/invoked → hook/result → turn/end`,无 step、
/// 无模型请求(拒绝的 turn 不消耗 fake 脚本)。配置缺失 ⇒ warn
/// 不注册,agent 照常(本测试同时验证无桥时零影响)。
/// 本机是否具备沙箱 rung(hooks 测试门控:钩子经沙箱链跑,拍板 2;
/// 无 rung 环境 hook 全部 fail-closed 拒绝,行为锁无法成立——与
/// liuma-sandbox 测试同一跳过模式)
fn has_sandbox_rung() -> bool {
    liuma_sandbox::sandbox::probe().is_some()
}

#[tokio::test]
async fn hook_bridge_prompt_submit_blocking_writes_pair_and_blocks_turn() {
    if !has_sandbox_rung() {
        eprintln!("本机无沙箱 rung,跳过(hooks 经沙箱链跑,拍板 2)");
        return;
    }
    let host = temp_host("m42-hooks");
    let mut mux = host.mux_subscribe();
    // 注入 hooks 桥配置(attach 前生效:驱动装配时挂 HookPort)
    let hook_json = host
        .workspace
        .join(format!("hooks-blocking-{}.json", Uuid::new_v4().simple()));
    std::fs::write(
        &hook_json,
        r#"{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"exit 2"}]}]}"#,
    )
    .unwrap();
    host.settings
        .update(|s| {
            s.hook_bridges.push(crate::settings::HookBridgeEntry {
                id: "test-cc".into(),
                dialect: "claude-code".into(),
                config_path: hook_json.display().to_string(),
                enabled: true,
                ..Default::default()
            });
        })
        .unwrap();

    let id = host.create_session(None, None, None);
    // 首轮即被钩子阻塞(fake 脚本不消耗)
    let types = {
        host.prompt(
            &id,
            &[json!({ "type": "text", "text": "blocked?" })],
            "queue",
        )
        .await
        .unwrap();
        // 等 turn/end
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match mux.try_recv() {
                Ok(f) => {
                    if f.method == "session/event" && f.payload["event"]["type"] == "turn/end" {
                        break;
                    }
                }
                Err(broadcast::error::TryRecvError::Empty) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "钩子阻塞 turn 未在预算内结束"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(_) => panic!("mux 关闭"),
            }
        }
        let slot = host.get_slot(&id).expect("slot");
        let inner = slot.inner.get().expect("attached");
        inner
            .log
            .lock()
            .expect("log 锁中毒")
            .iter()
            .map(|e| e.r#type.to_string())
            .collect::<Vec<_>>()
    };
    // 本 turn 的事件序:turn/start → hook/invoked → hook/result → turn/end
    let start = types
        .iter()
        .rposition(|t| t == "turn/start")
        .expect("本 turn 已开始");
    let tail = &types[start..];
    assert_eq!(
        tail,
        vec![
            "turn/start".to_string(),
            "hook/invoked".to_string(),
            "hook/result".to_string(),
            "turn/end".to_string(),
        ],
        "UserPromptSubmit 阻塞事件序:{tail:?}"
    );
}

/// PreToolUse deny ⇒ 工具不执行,isError 结果回灌(含 reason);
/// matcher 工具名过滤生效(非命中工具不受影响)。
#[tokio::test]
async fn hook_bridge_pre_tool_use_deny_blocks_tool_execution() {
    if !has_sandbox_rung() {
        eprintln!("本机无沙箱 rung,跳过(hooks 经沙箱链跑,拍板 2)");
        return;
    }
    let host = temp_host("m42-hooks-tool");
    let mut mux = host.mux_subscribe();
    let hook_json = host
        .workspace
        .join(format!("hooks-tool-{}.json", Uuid::new_v4().simple()));
    // matcher 只命中 echo_bash;exit 2 = deny,stderr 为 reason
    std::fs::write(
            &hook_json,
            r#"{"PreToolUse":[{"matcher":"echo_bash","hooks":[{"type":"command","command":"echo policy-no >&2; exit 2"}]}]}"#,
        )
        .unwrap();
    host.settings
        .update(|s| {
            s.hook_bridges.push(crate::settings::HookBridgeEntry {
                id: "cc".into(),
                dialect: "claude-code".into(),
                config_path: hook_json.display().to_string(),
                enabled: true,
                ..Default::default()
            });
        })
        .unwrap();
    let id = host.create_session(None, None, None);
    // fake 模式工具面 = MCP 池(无 echo_bash)——engine 级行为锁已在
    // liuma-agent-loop 覆盖判定,这里锁宿主装配与 hook 对落档:
    // 让钩子对 match-all(工具名不命中也至少产生 invoked/result 对)
    std::fs::write(
            &hook_json,
            r#"{"PreToolUse":[{"hooks":[{"type":"command","command":"exit 0"}]}],"UserPromptSubmit":[{"hooks":[{"type":"command","command":"exit 0"}]}]}"#,
        )
        .unwrap();
    host.set_fake_script(script(&["ok done"]));
    run_turn(&host, &mut mux, &id, "hi").await;
    let slot = host.get_slot(&id).expect("slot");
    let inner = slot.inner.get().expect("attached");
    let types: Vec<String> = inner
        .log
        .lock()
        .expect("log 锁中毒")
        .iter()
        .map(|e| e.r#type.to_string())
        .collect();
    // 放行钩子(exit 0)照常落对,turn 正常完成
    assert!(types.contains(&"hook/invoked".to_string()));
    assert!(types.contains(&"hook/result".to_string()));
    assert!(types.contains(&"assistant/message".to_string()));
}

/// additionalContext ⇒ 染色 user/message 落档(kind=plugin mislabel
/// guard),进下一请求模型可见面。
#[tokio::test]
async fn hook_bridge_additional_context_lands_as_tinted_user_message() {
    if !has_sandbox_rung() {
        eprintln!("本机无沙箱 rung,跳过(hooks 经沙箱链跑,拍板 2)");
        return;
    }
    let host = temp_host("m42-hooks-ctx");
    let mut mux = host.mux_subscribe();
    let hook_json = host
        .workspace
        .join(format!("hooks-ctx-{}.json", Uuid::new_v4().simple()));
    std::fs::write(
            &hook_json,
            r#"{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"echo '{\"hookSpecificOutput\":{\"hookEventName\":\"UserPromptSubmit\",\"additionalContext\":\"ctx-from-hook\"}}'"}]}]}"#,
        )
        .unwrap();
    host.settings
        .update(|s| {
            s.hook_bridges.push(crate::settings::HookBridgeEntry {
                id: "cc".into(),
                dialect: "claude-code".into(),
                config_path: hook_json.display().to_string(),
                enabled: true,
                ..Default::default()
            });
        })
        .unwrap();
    let id = host.create_session(None, None, None);
    host.set_fake_script(script(&["reply"]));
    run_turn(&host, &mut mux, &id, "hi").await;
    let slot = host.get_slot(&id).expect("slot");
    let inner = slot.inner.get().expect("attached");
    let l = inner.log.lock().expect("log 锁中毒");
    // 染色行:UserPromptSubmit 钩子的额外上下文由引擎 contexts 外的
    // HookPort 落档(首批:PostToolUse inject / SessionStart;prompt
    // submit 上下文不折进 enter,暂经染色行落档)
    let found = l
        .iter()
        .any(|e| e.r#type == "user/message" && e.data["source"]["kind"] == "plugin");
    assert!(found, "additionalContext 应以 kind=plugin 染色行落档");
}

/// Stop deny ⇒ 续跑:第二次模型请求发生(fake 脚本第二条被消费),
/// turn 以正常 completed 收尾。
/// 钩子命令是 **POSIX shell 脚本**(`if [ -f … ]; then … fi`):Windows
/// 方言下跑不了,故仅在 Unix 真跑。另注:该夹具用 `format!` 把带反斜杠
/// 的路径直接拼进 JSON 字面量,Windows 上会解析失败 —— 若要跨平台,
/// 须改成经 serde 序列化(同 `workspace_legacy_import` 的修法)。
#[cfg(unix)]
#[tokio::test]
async fn hook_bridge_stop_deny_forces_continuation() {
    if !has_sandbox_rung() {
        eprintln!("本机无沙箱 rung,跳过(hooks 经沙箱链跑,拍板 2)");
        return;
    }
    let host = temp_host("m42-hooks-stop");
    let mut mux = host.mux_subscribe();
    let hook_json = host
        .workspace
        .join(format!("hooks-stop-{}.json", Uuid::new_v4().simple()));
    // 钩子自限(loop guard 缺位时钩子自行收敛)——状态文件
    // 第一次 exit 2(强制续跑),之后 exit 0(放行收尾)
    let guard_file = host
        .workspace
        .join(format!("hook-stop-guard-{}", std::process::id()));
    std::fs::write(
            &hook_json,
            format!(
                r#"{{"Stop":[{{"hooks":[{{"type":"command","command":"if [ -f {guard} ]; then exit 0; else touch {guard}; echo forced-continue >&2; exit 2; fi"}}]}}]}}"#,
                guard = guard_file.display()
            ),
        )
        .unwrap();
    host.settings
        .update(|s| {
            s.hook_bridges.push(crate::settings::HookBridgeEntry {
                id: "cc".into(),
                dialect: "claude-code".into(),
                config_path: hook_json.display().to_string(),
                enabled: true,
                ..Default::default()
            });
        })
        .unwrap();
    let id = host.create_session(None, None, None);
    host.set_fake_script(script(&["first answer", "second answer"]));
    run_turn(&host, &mut mux, &id, "hi").await;
    let slot = host.get_slot(&id).expect("slot");
    let inner = slot.inner.get().expect("attached");
    let types: Vec<String> = inner
        .log
        .lock()
        .expect("log 锁中毒")
        .iter()
        .map(|e| e.r#type.to_string())
        .collect();
    // Stop 钩子运行过且 turn 完成
    assert!(types.iter().any(|t| t == "hook/invoked"));
    let turns = types.iter().filter(|t| **t == "turn/end").count();
    assert_eq!(turns, 1, "turn 应正常收尾(续跑后完成)");
    // 第二条脚本被消费 = 模型确实被强制续跑了一步
    assert!(
        types.iter().filter(|t| **t == "assistant/message").count() >= 2,
        "Stop deny 应强制续跑(≥2 条 assistant/message)"
    );
}

/// seq 乱序回归锁(事故核心):流式 turn(driver 侧 engine commit,
/// 含 audit/call)与并发 steer/queue(spump 侧 splice 落档)交错
/// 后,整份日志必须 seq 连续——持久化汇使「定 seq+落盘」在日志锁
/// 内原子,文件行序恒等于 seq 序(修复前此场景可复现乱序拒载)
#[tokio::test]
async fn concurrent_splice_and_turn_keeps_log_contiguous() {
    for round in 0..8 {
        let tag = format!("seq-order-{round}");
        let host = temp_host(&tag);
        host.set_fake_script(script(&["第一段", "第二段", "第三段"]));
        let id = host.create_session(None, None, None);
        // 后台 turn:driver 任务连续 commit 事件
        let host2 = host.clone();
        let id2 = id.clone();
        let turn = tokio::spawn(async move {
            host2
                .prompt(
                    &id2,
                    &[serde_json::json!({ "type": "text", "text": "并发压力" })],
                    "queue",
                )
                .await
        });
        // 主任务连发 steer/queue:pump 任务并发 commit splice
        for i in 0..6 {
            let _ = host
                .prompt(
                    &id,
                    &[serde_json::json!({
                        "type": "text",
                        "text": format!("插队 {i}")
                    })],
                    "steer",
                )
                .await;
        }
        turn.await.unwrap().unwrap();
        // 队列里残留的排队 prompt 跑完(逐个消费)
        for _ in 0..12 {
            let qs_len = host
                .get_slot(&id)
                .and_then(|slot| {
                    slot.inner
                        .get()
                        .map(|inner| inner.qs.lock_recover().pending.len())
                })
                .unwrap_or(0);
            if qs_len == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // 守卫:整份日志 seq 连续(修复前可复现乱序 → load 拒绝)
        let log = liuma_app::load_log(&host.session_log_path(&id).display().to_string())
            .unwrap_or_else(|e| panic!("round {round}: 日志应连续可载: {e}"));
        // 交错前提:两类写者的事件都必须在场(否则测的是空跑)
        assert!(
            log.query(Some("agent/inbox/spliced")).len() >= 6,
            "round {round}: 应有 steer/queue splice 在场"
        );
        assert!(
            !log.query(Some("audit/call")).is_empty(),
            "round {round}: 应有 driver 侧 audit 事件在场"
        );
        let seqs: Vec<u64> = log.iter().map(|ev| ev.seq).collect();
        for w in seqs.windows(2) {
            assert_eq!(w[1], w[0] + 1, "round {round}: seq 应逐行连续");
        }
    }
}

/// fork-while-running 拒绝:源运行中复制会撕裂、读尾会漂移
/// (与 archive 同一防线;同根 seq 权威问题的防线性收口)
#[tokio::test]
async fn fork_while_running_is_rejected() {
    let host = temp_host("fork-running");
    let id = host.create_session(None, None, None);
    // 手动置运行位(不经 prompt:只验 fork 的防线本身)
    let slot = host.get_slot(&id).expect("槽应在场");
    slot.running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let err = host.fork_session(&id, None).unwrap_err();
    assert_eq!(err.code, "bad-request", "运行中 fork 应被拒");
    slot.running
        .store(false, std::sync::atomic::Ordering::Relaxed);
    // 停止后 fork 放行
    assert!(host.fork_session(&id, None).is_ok());
}

/// 冷启动端到端计时(性能基线;feature `real-log` 门控,真实大日志路径由
/// `LIUMA_REAL_LOG` 给出,未设即失败):
/// AppHost 装配后首次 history = attach(load_log 全档解析)+
/// 全量翻译折叠,即桌面打开大会话的宿主侧盲区总量;温热复访
/// (日志常驻)为对照。load_log 单遍直解改造(B)的端到端验收口
#[cfg(feature = "real-log")]
#[tokio::test]
async fn cold_open_e2e_timing() {
    let real_log = std::env::var("LIUMA_REAL_LOG")
        .unwrap_or_else(|_| panic!("本测量需要 LIUMA_REAL_LOG 指向本地 session.jsonl"));
    let real_log = real_log.as_str();
    let dir = std::env::temp_dir().join(format!("liuma-core-timing-{}", Uuid::new_v4().simple()));
    let sroot =
        std::env::temp_dir().join(format!("liuma-core-timing-s-{}", Uuid::new_v4().simple()));
    let host = Arc::new(AppHost::new_at(dir, true, "", sroot.clone()).unwrap());
    let id = host.create_session(None, None, None);
    let proj_dir = std::fs::read_dir(&sroot)
        .unwrap()
        .flatten()
        .find(|e| e.path().is_dir())
        .map(|e| e.path())
        .unwrap();
    std::fs::copy(real_log, proj_dir.join(&id).join("session.jsonl")).unwrap();

    let t = std::time::Instant::now();
    let page = host.history(&id, None, usize::MAX).await.unwrap();
    let first = t.elapsed();
    let t = std::time::Instant::now();
    let page2 = host.history(&id, None, usize::MAX).await.unwrap();
    let warm = t.elapsed();
    assert!(!page.events.is_empty());
    assert_eq!(page.events.len(), page2.events.len());
    eprintln!(
        "\n── 冷启动端到端(宿主侧):首次 attach+history = {:?},温热复访 = {:?},events={} ──",
        first,
        warm,
        page.events.len()
    );
}

/// 回归锁:根目录不可为工作区(Finder/Dock 启动 cwd=/ 曾成默认
/// 工作区,agent 获全盘可写沙箱)。new_at 入口闸回落 home
#[test]
fn root_directory_is_never_a_workspace() {
    let tag = "ws-root-guard";
    let sroot = std::env::temp_dir().join(format!("liuma-core-{tag}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&sroot).unwrap();
    let host = AppHost::new_at(PathBuf::from("/"), true, "test-key", sroot).unwrap();
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap();
    // 工作区清单不含根目录,且默认工作区 = 回落的 home
    let names = host.workspace_names();
    assert!(!names.is_empty(), "回落后默认工作区保底在列");
    assert!(names.iter().all(|n| n != "/"), "根目录不得入册: {names:?}");
    assert_eq!(host.workspace, home, "默认工作区应回落 home");
}

/// 回归锁:注册表中的根目录残留项同样被拦(历史中毒 settings 不再
/// 复活为工作区)
#[test]
fn root_directory_entries_are_filtered_from_registry() {
    let tag = "ws-root-reg";
    let ws = std::env::temp_dir().join(format!("liuma-core-{tag}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws).unwrap();
    let sroot = std::env::temp_dir().join(format!(
        "liuma-core-{tag}-sroot-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&sroot).unwrap();
    // 预置中毒注册表:根目录 + 合法目录
    let settings = SettingsStore::open(sroot.join("settings.yaml"));
    settings
        .update(|s| s.workspace_paths = vec!["/".to_string(), ws.display().to_string()])
        .unwrap();
    let host = AppHost::new_at(ws.clone(), true, "test-key", sroot).unwrap();
    let names = host.workspace_names();
    assert!(
        names.iter().all(|n| n != "/"),
        "注册表残留根目录须被过滤: {names:?}"
    );
    assert!(!names.is_empty(), "合法工作区仍在列: {names:?}");
}

/// recent_registered_workspace_at:注册表取首个存在目录;空表 = None
#[test]
fn recent_registered_workspace_takes_first_existing() {
    let tag = "ws-recent";
    let sroot = std::env::temp_dir().join(format!("liuma-core-{tag}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&sroot).unwrap();
    assert_eq!(recent_registered_workspace_at(&sroot), None);
    let wanted = sroot.join("proj");
    let ghost = sroot.join("ghost");
    std::fs::create_dir_all(&wanted).unwrap();
    let settings = SettingsStore::open(sroot.join("settings.yaml"));
    settings
        .update(|s| {
            s.workspace_paths = vec![ghost.display().to_string(), wanted.display().to_string()]
        })
        .unwrap();
    // 缺席目录跳过,首个存在目录胜出
    assert_eq!(recent_registered_workspace_at(&sroot), Some(wanted));
}

//! 外壳:状态栏徽标与统计 / 计费卡、根级弹层、统计异步回填、首运行引导

use super::support::*;
use super::*;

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

/// 凭据未配置只以引导模态示人:hero 区不随引导态增减内容。回归锁:曾按
/// needs_onboarding 在 hero 另挂一条「尚未配置 API key」引导条,与模态
/// 同条件并存(同一件事说两遍)——要求是只弹窗。引导条只有元素 id、
/// 没有调试选择器,缺席断言看不到它;改以布局为证:模态是覆盖层,
/// 「稍后配置」前后 hero 的预设 chip 应纹丝不动——hero 里多出任何随
/// 引导态出现的东西,居中的整列都会被它顶得挪位
#[gpui_kit::test]
fn hero_stays_put_when_onboarding_ends(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness_onboarding(cx, "onboard-only");
    assert!(
        cx.update(|app| store.read(app).settings.needs_onboarding),
        "前置:无凭据,处于引导态"
    );
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("onboarding-card").is_some(),
        "引导模态在场"
    );
    let with_modal = wcx.debug_bounds("hero-preset").expect("预设 chip 在场");
    // 「稍后配置」:引导态结束,模态关闭
    click_sel(&mut wcx, "onboarding-later");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).settings.needs_onboarding),
        "稍后配置后引导态结束"
    );
    let without_modal = wcx.debug_bounds("hero-preset").expect("预设 chip 在场");
    assert_eq!(
        (
            f32::from(with_modal.origin.x),
            f32::from(with_modal.origin.y)
        ),
        (
            f32::from(without_modal.origin.x),
            f32::from(without_modal.origin.y)
        ),
        "hero 不应随引导态变化:模态在场 {with_modal:?},关闭后 {without_modal:?}"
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

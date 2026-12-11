//! 对话内卡片:计划审批 / 模式切换、问答卡、沙箱审批卡、任务条

use super::support::*;
use super::*;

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

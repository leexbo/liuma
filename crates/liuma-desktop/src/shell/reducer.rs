//! ServerRequest 帧 → 状态变更(纯函数)。副作用以 [`Effect`] 返回,由 store 执行——
//! 单测只喂帧断言状态与效果,不碰 GPUI。

use std::collections::HashMap;
use tracing::{debug, warn};

use liuma_core::proto::{
    DescribeValue, HostSessionStatus, ProjectionFrame, Question, QuestionRequestedFrame,
    ServerRequest, SessionEventFrame, SessionSummary,
};

use crate::features::chat::ChatState;

/// 待审计划(question/requested → UI 审批卡 → host.respond)
#[derive(Debug, Clone, PartialEq)]
pub struct PendingPlan {
    /// 应答回显键(本帧 rpcId)
    pub rpc_id: String,
    /// 所属会话
    pub session_id: String,
    /// 问题(含 detail = 计划正文)
    pub question: Question,
}

/// 通用问答(ask_user_question;question/requested 无 intent → UI 问答卡)
#[derive(Debug, Clone, PartialEq)]
pub struct PendingAsk {
    /// 应答回显键(本帧 rpcId)
    pub rpc_id: String,
    /// 所属会话
    pub session_id: String,
    /// 完整问题集(UI pager 分页,整批提交)
    pub questions: Vec<Question>,
    /// 关联 tool/call 日志 seq(行键 `call:{seq}`;骑通道问询缺席)
    pub call_id: Option<String>,
    /// 超时截止(epoch ms;阻塞问询缺席——卡头倒计时的数据源)
    pub deadline_ms: Option<i64>,
}

/// 待批沙箱升级(intent = sandbox-escalation;一次两钮,批准 = allow-once)
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    /// 应答回显键(本帧 rpcId)
    pub rpc_id: String,
    /// 所属会话
    pub session_id: String,
    /// 问题载荷(audit id / question = justification / data = 命令与模式)
    pub question: Question,
}

/// 帧应用后请求的副作用(由 store 执行:重拉清单/宿主信息/统计)
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// 重拉会话清单(session-added/removed、turn 边沿)
    Sessions,
    /// 重拉宿主信息(工作区变更)
    HostInfo,
    /// 统计落表(session/stats 推送;载荷 = 宿主聚合 JSON)
    StatsUpsert(String, serde_json::Value),
    /// 状态边沿的**延迟**刷新(清单 + 统计 + 分支):认领瞬间恰是
    /// driver 抢 worker 产出 user/message 帧的窗口,即时刷新与之抢
    /// 同一 tokio 池会推迟发送回显;上升沿让出 TTFT 窗口(1500ms),
    /// 下降沿短去抖合并连发 turn(300ms)。统计面由 session/stats
    /// 事件推送实时保鲜,此处只是丢帧安全网,晚一拍无碍
    StatusRefresh { id: String, delay_ms: u64 },
}

/// 多会话状态(可由帧纯函数推导的子集)
pub struct StoreState {
    /// 会话清单(list_sessions 全量)
    pub sessions: Vec<SessionSummary>,
    /// 会话 → 标题(投影/重命名;清单投影之上)
    pub titles: HashMap<String, String>,
    /// 当前会话
    pub current_id: Option<String>,
    /// 会话 → 执行中(host/session-status 维护;清单自带 running 仅在刷新时可见)
    pub running_by_id: HashMap<String, bool>,
    /// 会话 → 本 turn 起始墙钟(运行时长显示的记时起点;rising edge 记录)
    pub running_since_by_id: HashMap<String, std::time::Instant>,
    /// 宿主信息(describe 组装)
    pub host_info: DescribeValue,
    /// 选中工作区(侧栏单选互斥:与 current_id 不同时在场,仅由显式
    /// 点击工作区行/下拉设置;hero 态新建目标。读侧上下文走
    /// AppStore::effective_workspace)
    pub active_workspace: Option<String>,
    /// 会话 → 消息流投影(session/event 与 history 折叠)
    pub chats: HashMap<String, ChatState>,
    /// 会话 → 后台子代理清单(session/jobs 帧整体替换,job 含
    /// id/kind/label/status/detail/startedAt/finishedAt/prompt)
    pub jobs_by_id: HashMap<String, Vec<serde_json::Value>>,
    /// 待审计划(question/requested;resolved 清空)
    pub pending_plan: Option<PendingPlan>,
    /// 通用问答(ask_user_question;question/requested 无 intent;resolved 清空)
    pub pending_ask: Option<PendingAsk>,
    /// 待批沙箱升级(intent = sandbox-escalation;resolved 清空)
    pub pending_approval: Option<PendingApproval>,
    /// 会话 → 未决问答的 rpc(侧栏「待答」角标数据源:卡收起/超时转
    /// continued 后唯一的全局痕迹;resolved 按 rpc 收口)
    pub pending_by_session: HashMap<String, String>,
}

/// 应用一帧,返回待执行副作用。
///
/// 未列出的帧类型落 `_` 兜底静默忽略(`session/subscribed`、
/// `session/queue` 已列臂)。
pub fn apply_frame(state: &mut StoreState, frame: ServerRequest) -> Vec<Effect> {
    match frame.method.as_str() {
        "host/session-added" | "host/session-removed" => vec![Effect::Sessions],
        "host/session-status" => {
            let Ok(p) = serde_json::from_value::<HostSessionStatus>(frame.payload) else {
                return vec![];
            };
            let was = state.running_by_id.insert(p.session_id.clone(), p.running);
            let mut effects = Vec::new();
            if p.running && !was.unwrap_or(false) {
                // 上升沿:记 turn 起始墙钟(运行时长显示)
                state
                    .running_since_by_id
                    .insert(p.session_id.clone(), std::time::Instant::now());
            }
            if !p.running {
                // 清记时(时长已结算进 turn_tail)
                state.running_since_by_id.remove(&p.session_id);
            }
            // 边沿才刷新,且延迟执行(Effect::StatusRefresh):认领瞬间
            // 即时 refresh_list(全清单读盘)/refresh_stats(全量 fold)
            // 与 driver 抢同一 tokio 池,推迟发送回显。清单刷新晚一拍
            // 只影响标题摘录到达时机;统计由 session/stats 推送保鲜
            if was != Some(p.running) {
                let delay_ms = if p.running { 1500 } else { 300 };
                effects.push(Effect::StatusRefresh {
                    id: p.session_id.clone(),
                    delay_ms,
                });
            }
            effects
        }
        // 统计推送(事件驱动:宿主在 turn/start、step/start、audit/call
        // 落档点增量聚合后推;替代轮询)
        "session/stats" => {
            let Some(id) = frame.payload["sessionId"].as_str() else {
                return vec![];
            };
            let stats = frame.payload["stats"].clone();
            if stats.is_null() {
                return vec![];
            }
            vec![Effect::StatsUpsert(id.to_string(), stats)]
        }
        // 后台子代理清单(整体替换;host 注册表状态变化即广播)
        "session/jobs" => {
            let Some(id) = frame.payload["sessionId"].as_str() else {
                return vec![];
            };
            let jobs = frame.payload["jobs"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            state.jobs_by_id.insert(id.to_string(), jobs);
            vec![]
        }
        "host/workspace-changed" => vec![Effect::HostInfo, Effect::Sessions],
        // 订阅代际开基线:host 契约(空队列不发基线帧,由本帧表达清旧
        // 代)。缺此臂时,重订阅后旧代队列条目永久滞留——「插队 · 待
        // 投递」气泡与已落档 user/message 重复渲染(插队遗留 bug)
        "session/subscribed" => {
            let Some(id) = frame.payload["sessionId"].as_str() else {
                return vec![];
            };
            if let Some(chat) = state.chats.get_mut(id) {
                chat.queue.clear();
                // 乐观气泡与队列幽灵条同语义:重订阅 = 新代宿主权威,
                // 本地乐观态一律清空
                chat.pending_user.clear();
                chat.pending_user_claimed = false;
            }
            vec![]
        }
        // 队列/插队权威快照(整体替换;host 每次变更广播)。条目仅含文本
        // 块时可编辑
        "session/queue" => {
            let Some(id) = frame.payload["sessionId"].as_str() else {
                return vec![];
            };
            let entries = crate::features::chat::parse_queue_items(
                frame.payload["items"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            );
            state.chats.entry(id.to_string()).or_default().queue = entries;
            vec![]
        }
        "session/event" => {
            let Ok(f) = serde_json::from_value::<SessionEventFrame>(frame.payload) else {
                return vec![];
            };
            // 运行态从 turn 起止帧派生:turn 不一定由 UI 发起(外部经
            // host.prompt 注入的 turn 同样要亮状态行/侧栏点),UI 发送
            // 路径已先行置 true,此处上升沿幂等(不重置计时时钟)。
            // **边沿须补发 StatusRefresh**:宿主随后到达的
            // host/session-status 同值即非边沿,若此处吞掉边沿,结束时的
            // 清单刷新(标题摘录/统计回填)不再触发(实测标题恒「新会话」)
            let mut effects = Vec::new();
            match f.event.ty.as_str() {
                "turn/start" => {
                    let was = state.running_by_id.insert(f.session_id.clone(), true);
                    // 记时起点**按「有没有时钟」补**,不按运行态上升沿:
                    // UI 发送路径会先乐观置 running=true,轮到 turn/start
                    // 时已非上升沿——只按边沿记账会让时钟永不存在,状态
                    // 行恒显「用时 0 秒」。已有起点不重置(不把长轮清零)
                    if !state.running_since_by_id.contains_key(&f.session_id) {
                        state
                            .running_since_by_id
                            .insert(f.session_id.clone(), std::time::Instant::now());
                    }
                    if !was.unwrap_or(false) {
                        effects.push(Effect::StatusRefresh {
                            id: f.session_id.clone(),
                            delay_ms: 1500,
                        });
                    }
                }
                "turn/end" => {
                    let was = state.running_by_id.insert(f.session_id.clone(), false);
                    state.running_since_by_id.remove(&f.session_id);
                    if was.unwrap_or(false) {
                        effects.push(Effect::StatusRefresh {
                            id: f.session_id.clone(),
                            delay_ms: 300,
                        });
                    }
                }
                _ => {}
            }
            state.chats.entry(f.session_id).or_default().apply(&f.event);
            effects
        }
        // 投影增量(4b:LLM 标题生成成功后推送;全量兜底在 history/list)
        "session/projection" => {
            let Ok(f) = serde_json::from_value::<ProjectionFrame>(frame.payload) else {
                return vec![];
            };
            if f.key == "title"
                && let Some(t) = f.value.as_str().filter(|t| !t.is_empty())
            {
                state.titles.insert(f.session_id, t.to_string());
            }
            vec![]
        }
        "question/requested" => {
            let Ok(f) = serde_json::from_value::<QuestionRequestedFrame>(frame.payload.clone())
            else {
                warn!(
                    "[q] question/requested 解析失败: {}",
                    &frame.payload.to_string()[..frame.payload.to_string().len().min(300)]
                );
                return vec![];
            };
            debug!(
                "[q] question/requested 就位 session={} questions={}",
                f.session_id,
                f.questions.len()
            );
            if f.questions
                .first()
                .and_then(|q| q.intent.as_ref())
                .and_then(|i| i["kind"].as_str())
                == Some("sandbox-escalation")
            {
                // 沙箱升级审批:独立卡(一步两钮;data = 命令/模式载荷)
                if let Some(q) = f.questions.into_iter().next() {
                    state.pending_approval = Some(PendingApproval {
                        rpc_id: frame.rpc_id,
                        session_id: f.session_id,
                        question: q,
                    });
                }
            } else if f.questions.iter().any(|q| q.intent.is_some()) {
                // plan-review:保留既有 plan 审批通道
                if let Some(q) = f.questions.into_iter().next() {
                    state.pending_plan = Some(PendingPlan {
                        rpc_id: frame.rpc_id,
                        session_id: f.session_id,
                        question: q,
                    });
                }
            } else {
                // 通用 ask_user_question(完整问题集;UI pager 分页)。
                // continued 态(超时/冷恢复)不开卡:模型已拿 pending
                // 结果继续干活,只留角标 + 行「回答」入口
                state
                    .pending_by_session
                    .insert(f.session_id.clone(), frame.rpc_id.clone());
                if f.state.as_deref() == Some("continued") {
                    if state
                        .pending_ask
                        .as_ref()
                        .is_some_and(|a| a.rpc_id == frame.rpc_id)
                    {
                        state.pending_ask = None;
                    }
                    return vec![];
                }
                state.pending_ask = Some(PendingAsk {
                    rpc_id: frame.rpc_id,
                    session_id: f.session_id,
                    questions: f.questions,
                    call_id: f.call_id,
                    deadline_ms: f.deadline_ms,
                });
            }
            vec![]
        }
        "question/resolved" => {
            let Ok(f) = serde_json::from_value::<liuma_core::proto::QuestionResolvedFrame>(
                frame.payload.clone(),
            ) else {
                // 遗留形状(无必需字段):按旧语义全清三卡
                state.pending_plan = None;
                state.pending_ask = None;
                state.pending_approval = None;
                return vec![];
            };
            // 按 rpc 精确收口(不再无条件清三卡):多交互并存时各自的
            // resolved 不误伤他人;角标同步按 rpc 回收
            if state
                .pending_ask
                .as_ref()
                .is_some_and(|a| a.rpc_id == f.question_rpc_id)
            {
                state.pending_ask = None;
            }
            if state
                .pending_plan
                .as_ref()
                .is_some_and(|p| p.rpc_id == f.question_rpc_id)
            {
                state.pending_plan = None;
            }
            if state
                .pending_approval
                .as_ref()
                .is_some_and(|p| p.rpc_id == f.question_rpc_id)
            {
                state.pending_approval = None;
            }
            if state.pending_by_session.get(&f.session_id) == Some(&f.question_rpc_id)
                && f.outcome != "timed-out"
            {
                state.pending_by_session.remove(&f.session_id);
            }
            vec![]
        }
        _ => vec![],
    }
}

/// 运行时长格式(秒取整、分钟位两位零填充)。
/// 例:`0秒`、`15秒`、`2分05秒`。
pub fn format_run_duration(d: std::time::Duration) -> String {
    format_run_duration_l(d, crate::kits::i18n::current_locale())
}

/// [`format_run_duration`] 显式档核(测试双语言断言用)
pub fn format_run_duration_l(d: std::time::Duration, locale: &str) -> String {
    use crate::kits::i18n::t;
    let secs = d.as_secs();
    if secs < 60 {
        t!("time.duration_s", locale = locale, v = secs).into_owned()
    } else {
        let (minutes, seconds) = (secs / 60, secs % 60);
        // 秒位两位零填充(格式规格不走文案模板,先格式化再进模板)
        t!(
            "time.duration_ms",
            locale = locale,
            mins = minutes,
            secs = format!("{seconds:02}")
        )
        .into_owned()
    }
}

/// 运行时长宽排格式(数字与单位空格分隔、不零填充;时位仅 >0 出,
/// 分位总秒 ≥60 出,秒恒出)。
/// 例:`0 秒`、`15 秒`、`1 分 58 秒`、`1 时 2 分 3 秒`。
pub fn format_run_duration_wide(d: std::time::Duration) -> String {
    format_run_duration_wide_l(d, crate::kits::i18n::current_locale())
}

/// [`format_run_duration_wide`] 显式档核(测试双语言断言用)
pub fn format_run_duration_wide_l(d: std::time::Duration, locale: &str) -> String {
    use crate::kits::i18n::t;
    let secs = d.as_secs();
    if secs < 60 {
        return t!("time.duration_wide_s", locale = locale, v = secs).into_owned();
    }
    if secs < 3600 {
        return t!(
            "time.duration_wide_ms",
            locale = locale,
            mins = secs / 60,
            secs = secs % 60
        )
        .into_owned();
    }
    t!(
        "time.duration_wide_hms",
        locale = locale,
        hours = secs / 3600,
        mins = (secs % 3600) / 60,
        secs = secs % 60
    )
    .into_owned()
}

/// 相对时间(侧栏行;now 注入以便测试)
pub fn relative_time(now_ms: u64, ts_ms: u64) -> String {
    relative_time_l(now_ms, ts_ms, crate::kits::i18n::current_locale())
}

/// [`relative_time`] 显式档核(测试双语言断言用)
pub fn relative_time_l(now_ms: u64, ts_ms: u64, locale: &str) -> String {
    use crate::kits::i18n::t;
    let d = now_ms.saturating_sub(ts_ms);
    if d < 60_000 {
        t!("time.rel_just_now", locale = locale).into_owned()
    } else if d < 3_600_000 {
        t!("time.rel_mins_ago", locale = locale, n = d / 60_000).into_owned()
    } else if d < 86_400_000 {
        t!("time.rel_hours_ago", locale = locale, n = d / 3_600_000).into_owned()
    } else if d < 7 * 86_400_000 {
        t!("time.rel_days_ago", locale = locale, n = d / 86_400_000).into_owned()
    } else {
        t!("time.rel_earlier", locale = locale).into_owned()
    }
}

/// 会话工作区键:带前缀取前缀,否则默认工作区名(= basename(cwd),
/// 由调用方随 describe 填入 workspaces[0])
pub fn workspace_of<'a>(session_id: &'a str, default_ws: &'a str) -> &'a str {
    match session_id.split_once('/') {
        Some((ws, _)) => ws,
        None => default_ws,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn format_run_duration_seconds_and_minutes() {
        assert_eq!(
            format_run_duration(std::time::Duration::from_secs(0)),
            "0秒"
        );
        assert_eq!(
            format_run_duration(std::time::Duration::from_secs(15)),
            "15秒"
        );
        assert_eq!(
            format_run_duration(std::time::Duration::from_secs(59)),
            "59秒"
        );
        assert_eq!(
            format_run_duration(std::time::Duration::from_secs(60)),
            "1分00秒"
        );
        assert_eq!(
            format_run_duration(std::time::Duration::from_secs(125)),
            "2分05秒"
        );
        // en(显式语言核,不触进程语言盘)
        assert_eq!(
            format_run_duration_l(std::time::Duration::from_secs(0), "en"),
            "0s"
        );
        assert_eq!(
            format_run_duration_l(std::time::Duration::from_secs(60), "en"),
            "1m 00s"
        );
        assert_eq!(
            format_run_duration_l(std::time::Duration::from_secs(125), "en"),
            "2m 05s"
        );
    }

    /// 宽排运行时长:不零填充、空格分隔、时位仅 >0 出
    #[test]
    fn format_run_duration_wide_spaced_no_padding() {
        assert_eq!(
            format_run_duration_wide(std::time::Duration::from_secs(0)),
            "0 秒"
        );
        assert_eq!(
            format_run_duration_wide(std::time::Duration::from_secs(59)),
            "59 秒"
        );
        assert_eq!(
            format_run_duration_wide(std::time::Duration::from_secs(118)),
            "1 分 58 秒"
        );
        assert_eq!(
            format_run_duration_wide_l(std::time::Duration::from_secs(3600), "zh-CN"),
            "1 时 0 分 0 秒"
        );
        assert_eq!(
            format_run_duration_wide_l(std::time::Duration::from_secs(118), "en"),
            "1m 58s"
        );
        assert_eq!(
            format_run_duration_wide_l(std::time::Duration::from_secs(3661), "en"),
            "1h 1m 1s"
        );
    }

    /// session/jobs 帧整体替换 jobs_by_id(运行中清单实时可达,
    /// 不等会话清单刷新)
    #[test]
    fn jobs_frame_replaces_jobs_by_id() {
        let mut st = state();
        st.current_id = Some("s-p".into());
        let f = frame(
            "session/jobs",
            serde_json::json!({
                "sessionId": "s-p",
                "jobs": [
                    { "id": "s-c1", "kind": "subagent", "label": "统计 TODO",
                      "status": "running", "startedAt": 1_000,
                      "prompt": "请统计仓库 TODO" },
                    { "id": "s-c2", "kind": "subagent", "label": "旧任务",
                      "status": "completed", "detail": "可继续",
                      "startedAt": 1_000, "finishedAt": 9_000 },
                ],
            }),
        );
        let effects = apply_frame(&mut st, f);
        assert!(effects.is_empty());
        let jobs = &st.jobs_by_id["s-p"];
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0]["status"], "running");
        assert_eq!(jobs[1]["detail"], "可继续");

        // 第二帧整体替换(清单缩为 0 = 全部离场)
        let f = frame(
            "session/jobs",
            serde_json::json!({ "sessionId": "s-p", "jobs": [] }),
        );
        apply_frame(&mut st, f);
        assert!(st.jobs_by_id["s-p"].is_empty());
    }

    /// jobs 帧透传新字段:对等互发的 lastMessage 摘要(行副行可见性;
    /// 整帧透传,零改逻辑)
    #[test]
    fn jobs_frame_carries_last_message() {
        let mut st = state();
        let f = frame(
            "session/jobs",
            serde_json::json!({
                "sessionId": "s-p",
                "jobs": [
                    { "id": "s-c1", "kind": "subagent", "label": "互发中的代理",
                      "status": "running", "startedAt": 1_000,
                      "lastMessage": "Message from agent Worker A: handoff" },
                ],
            }),
        );
        apply_frame(&mut st, f);
        let j = &st.jobs_by_id["s-p"][0];
        assert_eq!(j["status"], "running");
        assert_eq!(j["lastMessage"], "Message from agent Worker A: handoff");
    }

    fn state() -> StoreState {
        StoreState {
            sessions: vec![],
            titles: HashMap::new(),
            current_id: None,
            running_by_id: HashMap::new(),
            running_since_by_id: HashMap::new(),
            jobs_by_id: HashMap::new(),
            host_info: DescribeValue {
                version: "0".into(),
                cwd: "/w".into(),
                provider: None,
                model: None,
                models: vec![],
                efforts: vec![],
                permissions: vec![],
                presets: vec![],
                workspaces: vec!["w".into()],
                attached_sessions: 0,
                can_open_path: false,
            },
            active_workspace: None,
            chats: HashMap::new(),
            pending_plan: None,
            pending_ask: None,
            pending_approval: None,
            pending_by_session: HashMap::new(),
        }
    }

    fn frame(method: &str, payload: serde_json::Value) -> ServerRequest {
        ServerRequest {
            r#type: "server-request".into(),
            rpc_id: "t".into(),
            method: method.into(),
            payload,
        }
    }

    #[test]
    fn session_added_removed_refresh_list() {
        let mut st = state();
        assert_eq!(
            apply_frame(&mut st, frame("host/session-added", json!({}))),
            vec![Effect::Sessions]
        );
        assert_eq!(
            apply_frame(&mut st, frame("host/session-removed", json!({}))),
            vec![Effect::Sessions]
        );
    }

    /// 沙箱升级审批路由:intent kind = sandbox-escalation → pending_approval
    /// (不与 plan/ask 混);question/resolved 清空
    #[test]
    fn approval_intent_routes_to_pending_approval() {
        let mut st = state();
        let payload = serde_json::json!({
            "sessionId": "s-p",
            "questions": [{
                "id": "audit-1",
                "question": "命令需要写工作区外的用户目录",
                "intent": { "kind": "sandbox-escalation" },
                "data": { "toolName": "bash", "command": "touch ~/x",
                          "currentMode": "workspace-write", "targetMode": "full-access" },
            }]
        });
        apply_frame(&mut st, frame("question/requested", payload));
        let Some(p) = &st.pending_approval else {
            panic!("应路由到 pending_approval");
        };
        assert_eq!(
            p.question.data.as_ref().unwrap()["targetMode"],
            "full-access"
        );
        assert!(st.pending_plan.is_none(), "不与 plan 通道混");
        assert!(st.pending_ask.is_none(), "不与 ask 通道混");
        apply_frame(&mut st, frame("question/resolved", serde_json::json!({})));
        assert!(st.pending_approval.is_none(), "resolved 应清空");
    }

    #[test]
    fn status_edges_drive_stats_and_list() {
        let mut st = state();
        // 起跑(上升沿):延迟刷新让出 TTFT 窗口——不与 driver 抢
        // worker(即时刷新推迟发送回显),记时照常
        let eff = apply_frame(
            &mut st,
            frame(
                "host/session-status",
                json!({ "sessionId": "s1", "running": true }),
            ),
        );
        assert_eq!(
            eff,
            vec![Effect::StatusRefresh {
                id: "s1".into(),
                delay_ms: 1500
            }],
        );
        assert_eq!(st.running_by_id.get("s1"), Some(&true));
        assert!(st.running_since_by_id.contains_key("s1"), "起跑记时");
        // 重复 running=true:非边沿,零效果(统计由 session/stats 推送保鲜)
        let eff = apply_frame(
            &mut st,
            frame(
                "host/session-status",
                json!({ "sessionId": "s1", "running": true }),
            ),
        );
        assert!(eff.is_empty());
        // 收尾(下降沿):短去抖合并连发 turn
        let eff = apply_frame(
            &mut st,
            frame(
                "host/session-status",
                json!({ "sessionId": "s1", "running": false }),
            ),
        );
        assert_eq!(
            eff,
            vec![Effect::StatusRefresh {
                id: "s1".into(),
                delay_ms: 300
            }],
        );
        assert_eq!(st.running_by_id.get("s1"), Some(&false));
        assert!(!st.running_since_by_id.contains_key("s1"), "收尾清记时");
    }

    /// session/stats 推送 → StatsUpsert(事件驱动实时统计)
    #[test]
    fn stats_push_maps_to_upsert() {
        let mut st = state();
        let eff = apply_frame(
            &mut st,
            frame(
                "session/stats",
                json!({ "sessionId": "s1", "stats": { "turns": 2, "contextUsed": 5000 } }),
            ),
        );
        assert_eq!(
            eff,
            vec![Effect::StatsUpsert(
                "s1".into(),
                json!({ "turns": 2, "contextUsed": 5000 })
            )]
        );
        // 形状残缺:静默忽略
        assert!(apply_frame(&mut st, frame("session/stats", json!({}))).is_empty());
    }

    /// 运行态从 turn 起止帧派生:turn 非 UI 发起(外部 host.prompt)
    /// 时也须亮起——否则状态行/侧栏点全盲(探针直发 turn 实测事故)
    #[test]
    fn turn_frames_drive_running_state_for_external_turns() {
        let mut st = state();
        let ev = |ty: &str, seq: u64| {
            frame(
                "session/event",
                json!({
                    "sessionId": "s1",
                    "event": { "type": ty, "seq": seq, "time": 1000 + seq as i64, "data": {} },
                }),
            )
        };
        assert_eq!(st.running_by_id.get("s1"), None);
        // 外部 turn:上升沿补发延迟清单刷新(与 host/session-status
        // 同款;宿主的同值帧随后不再构成边沿,刷新不能丢)
        assert_eq!(
            apply_frame(&mut st, ev("turn/start", 1)),
            vec![Effect::StatusRefresh {
                id: "s1".into(),
                delay_ms: 1500
            }],
        );
        assert_eq!(st.running_by_id.get("s1"), Some(&true));
        assert!(st.running_since_by_id.contains_key("s1"), "起跑记时");
        // UI 发送路径已先置 true:重复 turn/start 幂等,不重置记时时钟
        let since = *st.running_since_by_id.get("s1").expect("记时在场");
        assert!(apply_frame(&mut st, ev("turn/start", 2)).is_empty());
        assert_eq!(
            st.running_since_by_id.get("s1"),
            Some(&since),
            "上升沿不得重置计时"
        );
        assert_eq!(
            apply_frame(&mut st, ev("turn/end", 3)),
            vec![Effect::StatusRefresh {
                id: "s1".into(),
                delay_ms: 300
            }],
            "收尾下降沿补发清单刷新(标题摘录依赖)",
        );
        assert_eq!(st.running_by_id.get("s1"), Some(&false));
        assert!(!st.running_since_by_id.contains_key("s1"), "收尾清记时");
        // UI 发送路径先乐观置 running=true(此时还没有 turn/start):
        // 轮到 turn/start 已经不是上升沿,但仍必须补上记时起点
        // —— 否则「工作中，用时 0 秒」会永远停在 0。
        let mut optimistic = state();
        optimistic.running_by_id.insert("s1".into(), true);
        assert!(!optimistic.running_since_by_id.contains_key("s1"));
        apply_frame(&mut optimistic, ev("turn/start", 1));
        assert!(
            optimistic.running_since_by_id.contains_key("s1"),
            "非上升沿的 turn/start 也要补记时起点"
        );
        // 宿主同值帧随后到达:已非边沿,零效果
        assert!(
            apply_frame(
                &mut st,
                frame(
                    "host/session-status",
                    json!({ "sessionId": "s1", "running": false }),
                ),
            )
            .is_empty()
        );
    }

    #[test]
    fn workspace_changed_refreshes_both() {
        let mut st = state();
        assert_eq!(
            apply_frame(&mut st, frame("host/workspace-changed", json!({}))),
            vec![Effect::HostInfo, Effect::Sessions]
        );
    }

    #[test]
    fn session_event_feeds_chat_projection() {
        let mut st = state();
        let eff = apply_frame(
            &mut st,
            frame(
                "session/event",
                json!({
                    "sessionId": "s1",
                    "event": { "type": "user/message", "seq": 2, "time": 0,
                        "data": { "id": "u1", "content": [ { "type": "text", "text": "hi" } ] },
                        "surfaceOp": "append" },
                }),
            ),
        );
        assert_eq!(eff, vec![]);
        let chat = st.chats.get("s1").expect("投影已建");
        assert_eq!(chat.nodes.len(), 1);
    }

    #[test]
    fn projection_title_updates_state_titles() {
        let mut st = state();
        assert!(
            apply_frame(
                &mut st,
                frame(
                    "session/projection",
                    json!({ "sessionId": "s1", "key": "title", "value": "Justfile", "seq": 0 }),
                ),
            )
            .is_empty()
        );
        assert_eq!(st.titles.get("s1").map(String::as_str), Some("Justfile"));
        // 空值投影:不覆盖(清单摘录兜底)
        assert!(
            apply_frame(
                &mut st,
                frame(
                    "session/projection",
                    json!({ "sessionId": "s1", "key": "title", "value": "", "seq": 0 }),
                ),
            )
            .is_empty()
        );
        assert_eq!(st.titles.get("s1").map(String::as_str), Some("Justfile"));
        // 非 title 键:不影响标题
        assert!(
            apply_frame(
                &mut st,
                frame(
                    "session/projection",
                    json!({ "sessionId": "s1", "key": "other", "value": "x", "seq": 0 }),
                ),
            )
            .is_empty()
        );
        assert_eq!(st.titles.get("s1").map(String::as_str), Some("Justfile"));
    }

    #[test]
    fn question_lifecycle_sets_and_clears_plan() {
        let mut st = state();
        apply_frame(
            &mut st,
            frame(
                "question/requested",
                json!({
                    "sessionId": "s1",
                    "questions": [ { "id": "plan", "question": "批准该计划?",
                        "header": "计划待批准", "detail": "# 计划",
                        "options": [ { "label": "批准" } ],
                        "intent": { "kind": "plan-review", "approve": "批准" } } ],
                }),
            ),
        );
        let plan = st.pending_plan.as_ref().expect("待审计划已设");
        assert_eq!(plan.session_id, "s1");
        assert_eq!(plan.question.detail.as_deref(), Some("# 计划"));
        // resolved 清空
        apply_frame(
            &mut st,
            frame("question/resolved", json!({ "questionRpcId": "t" })),
        );
        assert!(st.pending_plan.is_none());
    }

    /// 真实 ask_user_question 载荷(线上会话日志原样)→ pending_ask
    /// 就位(此前线上「不弹窗」,用真实形状锁解析)
    #[test]
    fn question_requested_real_payload_sets_pending_ask() {
        let mut st = state();
        let payload: serde_json::Value = serde_json::from_str(
            r#"{"sessionId":"s-3cb1","questions":[{"id":"switch_mode","header":"切换语义","question":"「TTS/ASR/LLM 都切换为阿里百炼」的含义是？","options":[{"label":"默认走百炼，保留本地后端可切回 (Recommended)","description":"backend 枚举新增 DashScope 并设为缺省真实后端"},{"label":"彻底替换，移除本地后端","description":"移除 sherpa/IndexTTS"}],"multi_select":false}]}"#,
        )
        .unwrap();
        let eff = apply_frame(
            &mut st,
            ServerRequest {
                r#type: "server-request".into(),
                rpc_id: "rpc-1".into(),
                method: "question/requested".into(),
                payload,
            },
        );
        assert!(eff.is_empty());
        let ask = st.pending_ask.as_ref().expect("pending_ask 应就位");
        assert_eq!(ask.session_id, "s-3cb1");
        assert_eq!(ask.questions.len(), 1);
        assert_eq!(ask.questions[0].id, "switch_mode");
        assert_eq!(ask.questions[0].options.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn unknown_frames_ignored() {
        let mut st = state();
        for method in [
            "question/requested", // 空 payload 解析失败 → 静默忽略
            "host/whatever",
        ] {
            assert_eq!(apply_frame(&mut st, frame(method, json!({}))), vec![]);
        }
    }

    /// 回归锁:subscribed 清旧代队列(host 空队列不发基线帧,由本帧
    /// 表达)——缺失时重订阅后旧代「插队 · 待投递」气泡滞留,与已落档
    /// user/message 重复渲染;乐观用户气泡同语义一并清空。
    #[test]
    fn subscribed_clears_stale_queue() {
        let mut st = state();
        let chat = st.chats.entry("s-sub".into()).or_default();
        chat.queue = vec![crate::features::chat::QueueEntry {
            id: "q1".into(),
            placement: crate::features::chat::QueuePlacement::Steering,
            preview: "插队的".into(),
            text: Some("插队的".into()),
        }];
        chat.pending_user
            .push(crate::features::chat::projection::PendingUser {
                id: "m-1".into(),
                text: "乐观的".into(),
            });
        chat.pending_user_claimed = true;
        let eff = apply_frame(
            &mut st,
            frame(
                "session/subscribed",
                json!({ "sessionId": "s-sub", "lastSeq": 7 }),
            ),
        );
        assert!(eff.is_empty());
        let chat = st.chats.get("s-sub").expect("chat 在场");
        assert!(chat.queue.is_empty());
        assert!(
            chat.pending_user.is_empty(),
            "重订阅应清乐观气泡(新代宿主权威)"
        );
        assert!(!chat.pending_user_claimed);

        // 未附着过的会话:清空为 no-op,不建空 chat 条目
        let eff = apply_frame(
            &mut st,
            frame(
                "session/subscribed",
                json!({ "sessionId": "s-absent", "lastSeq": 0 }),
            ),
        );
        assert!(eff.is_empty());
        assert!(!st.chats.contains_key("s-absent"));
    }

    #[test]
    fn relative_time_buckets() {
        let now = 10_000_000_000u64;
        assert_eq!(relative_time(now, now), "刚刚");
        assert_eq!(relative_time(now, now - 5 * 60_000), "5 分钟前");
        assert_eq!(relative_time(now, now - 3 * 3_600_000), "3 小时前");
        assert_eq!(relative_time(now, now - 2 * 86_400_000), "2 天前");
        assert_eq!(relative_time(now, now - 30 * 86_400_000), "更早");
        // en(显式档核,不触全局 locale)
        assert_eq!(relative_time_l(now, now, "en"), "Just now");
        assert_eq!(
            relative_time_l(now, now - 5 * 60_000, "en"),
            "5 minutes ago"
        );
        assert_eq!(
            relative_time_l(now, now - 3 * 3_600_000, "en"),
            "3 hours ago"
        );
        assert_eq!(
            relative_time_l(now, now - 2 * 86_400_000, "en"),
            "2 days ago"
        );
        assert_eq!(relative_time_l(now, now - 30 * 86_400_000, "en"), "Earlier");
    }

    #[test]
    fn workspace_key_split() {
        assert_eq!(workspace_of("proj/s-1", "w"), "proj");
        assert_eq!(workspace_of("s-1", "w"), "w");
    }

    /// resolved 按 rpc 精确收口:ask 的 resolved 不清 plan/approval 卡;
    /// 非本人 rpc 不清卡;角标按 rpc 回收(timed-out 保留——仍可答)。
    #[test]
    fn resolved_matches_by_rpc_id() {
        let mut st = state();
        // 三卡并存(同一会话理论上串行,但收口语义必须精确)
        st.pending_ask = Some(PendingAsk {
            rpc_id: "r-ask".into(),
            session_id: "s1".into(),
            questions: vec![],
            call_id: None,
            deadline_ms: None,
        });
        st.pending_plan = Some(PendingPlan {
            rpc_id: "r-plan".into(),
            session_id: "s1".into(),
            question: Question {
                id: "plan".into(),
                question: "q".into(),
                header: None,
                detail: None,
                options: None,
                multi_select: None,
                intent: None,
                data: None,
            },
        });
        st.pending_by_session.insert("s1".into(), "r-ask".into());
        // ask 的 answered resolved:只清 ask + 角标
        apply_frame(
            &mut st,
            ServerRequest {
                r#type: "server-request".into(),
                rpc_id: "x".into(),
                method: "question/resolved".into(),
                payload: json!({
                    "sessionId": "s1", "questionRpcId": "r-ask", "outcome": "answered"
                }),
            },
        );
        assert!(st.pending_ask.is_none(), "本人 resolved 收口 ask");
        assert!(st.pending_plan.is_some(), "他人卡不得误伤");
        assert!(
            !st.pending_by_session.contains_key("s1"),
            "answered 回收角标"
        );
        // timed-out:卡在(pending 由后续帧处理)、角标保留
        st.pending_by_session.insert("s1".into(), "r-ask2".into());
        apply_frame(
            &mut st,
            ServerRequest {
                r#type: "server-request".into(),
                rpc_id: "x".into(),
                method: "question/resolved".into(),
                payload: json!({
                    "sessionId": "s1", "questionRpcId": "r-ask2", "outcome": "timed-out"
                }),
            },
        );
        assert_eq!(
            st.pending_by_session.get("s1").map(String::as_str),
            Some("r-ask2"),
            "timed-out 保留角标(仍可答)"
        );
        // plan 的 resolved:清 plan 不动角标外的东西
        apply_frame(
            &mut st,
            ServerRequest {
                r#type: "server-request".into(),
                rpc_id: "x".into(),
                method: "question/resolved".into(),
                payload: json!({
                    "sessionId": "s1", "questionRpcId": "r-plan", "outcome": "approved"
                }),
            },
        );
        assert!(st.pending_plan.is_none());
        assert!(st.pending_by_session.contains_key("s1"));
    }

    /// continued 问询(超时/冷恢复)不开卡只记角标;open 问询开卡 + 记角标。
    #[test]
    fn continued_request_opens_no_card_but_flags_badge() {
        let mut st = state();
        let q = json!([{
            "id": "q1", "question": "继续?", "multiSelect": false
        }]);
        // continued 帧
        apply_frame(
            &mut st,
            ServerRequest {
                r#type: "server-request".into(),
                rpc_id: "r-c".into(),
                method: "question/requested".into(),
                payload: json!({
                    "sessionId": "s1", "questions": q, "state": "continued",
                    "callId": "7"
                }),
            },
        );
        assert!(st.pending_ask.is_none(), "continued 不开卡");
        assert_eq!(
            st.pending_by_session.get("s1").map(String::as_str),
            Some("r-c")
        );
        // open 帧(带 deadline)
        apply_frame(
            &mut st,
            ServerRequest {
                r#type: "server-request".into(),
                rpc_id: "r-o".into(),
                method: "question/requested".into(),
                payload: json!({
                    "sessionId": "s1", "questions": q, "callId": "8",
                    "deadlineMs": 123_456
                }),
            },
        );
        let ask = st.pending_ask.as_ref().expect("open 应开卡");
        assert_eq!(ask.rpc_id, "r-o");
        assert_eq!(ask.call_id.as_deref(), Some("8"));
        assert_eq!(ask.deadline_ms, Some(123_456));
        assert_eq!(
            st.pending_by_session.get("s1").map(String::as_str),
            Some("r-o")
        );
    }
}

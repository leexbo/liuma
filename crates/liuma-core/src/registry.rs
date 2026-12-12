//! 多会话注册表:应用核心(AppHost)。
//!
//! 会话模型:sessionId = 会话目录名;日志文件位于
//! `<LIUMA_HOME|~/.liuma>/sessions/<projectKey(workspace)>/<id>/session.jsonl`
//! (独立目录防冲突)。**冷会话**(仅文件)
//! 在首次 `history` / `prompt` 时懒装配——装配配方与
//! `liuma chat` 同源(`Resolved::resolve` → `InvariantGate` →
//! `build_tools` → [`liuma_app::Session`])。每个附着会话一个 worker
//! 任务:启动时若日志已有未收口的待审计划(崩溃时 turn 内评审被打断)
//! 先 re-ask,然后串行驱动 turn(队列模式);计划评审在 turn 内经
//! exit_plan_mode → [`AppHost::review_plan`] 阻塞完成,应答走
//! `respond`。所有会话写入(turn/session_event)都发生在 worker 内
//! ——唯一写入者,无跨任务锁竞争。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{debug, error, warn};

pub use liuma_agent_loop::LlmEvent;
use liuma_agent_loop::{
    CancelToken, LlmTransport, RequestHeader, SteerInput, ToolSet, TurnOutcome,
};
use liuma_app::{Resolved, Session};
use liuma_attachment::ImageMediaType;
use liuma_llm::{FakeProvider, HttpTransport, InvariantGate};
use liuma_session::{EventEnvelope, EventLog};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use uuid::Uuid;

use crate::credentials::resolve_credential;
use crate::lock::{LockRecover as _, RwLockRecover as _};
use crate::proto::{
    ArchivedSessionSummary, HistoryEntry, HistoryValue, HostSessionAdded, HostSessionStatus,
    ProjectionFrame, Projections, Question, QuestionOption, QuestionRequestedFrame,
    QuestionResolvedFrame, RespondReceipt, RpcError, RpcResult, ServerRequest, SessionEventFrame,
    SessionSummary, SubscribedFrame,
};
use crate::settings::{
    BillingConfig, BillingKind, BillingSnapshot, ProviderEntry, SettingsFile, SettingsStore,
    json_path, json_percent,
};
use crate::stats;
use crate::translate::{ProviderInfo, Translator};

/// 任意会话(真实 / fake 双臂;liuma-app Session 是泛型,非 trait 对象)
enum AnySession {
    /// 真实:闸门包 HTTP transport + preset 全量工具
    Real(Session<InvariantGate<HttpTransport>, ToolSet>),
    /// fake(自检/测试;工具面 = skill 工具(非子代理)或空集——目录/
    /// 手势门控与真实会话同源 = skill 工具在场)
    Fake(Session<InvariantGate<FakeProvider>, ToolSet>),
}

impl AnySession {
    async fn turn_with(
        &mut self,
        input: &str,
        input_id: Option<&str>,
        images: &[liuma_attachment::ImageAttachmentRef],
        files: &[liuma_attachment::FileAttachmentRef],
        contexts: &[Value],
        on_event: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> anyhow::Result<TurnOutcome> {
        match self {
            AnySession::Real(s) => {
                s.turn_with(input, input_id, images, files, contexts, on_event)
                    .await
            }
            AnySession::Fake(s) => {
                s.turn_with(input, input_id, images, files, contexts, on_event)
                    .await
            }
        }
    }

    fn session_event(&mut self, ty: &str, data: Value) -> anyhow::Result<u64> {
        match self {
            AnySession::Real(s) => s.session_event(ty, data),
            AnySession::Fake(s) => s.session_event(ty, data),
        }
    }

    /// 手动压缩(/compact):返回 `Some((seq, items, tokens))` =
    /// 落档 compaction/summary 的 seq 与统计;None = 无可压缩。
    /// `on_event` 见 [`crate::Session::compact_now`](渲染广播位)。
    async fn compact_now(
        &mut self,
        on_event: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> anyhow::Result<Option<(u64, u64, u64)>> {
        match self {
            AnySession::Real(s) => s.compact_now(on_event).await,
            AnySession::Fake(s) => s.compact_now(on_event).await,
        }
    }

    fn set_hook_port(&mut self, port: Arc<dyn liuma_agent_loop::hooks::HookPortObj>) {
        match self {
            AnySession::Real(s) => s.set_hook_port(port),
            AnySession::Fake(s) => s.set_hook_port(port),
        }
    }

    fn set_turn_tail_snapshot(&mut self, port: Arc<dyn liuma_agent_loop::TurnTailSnapshotObj>) {
        match self {
            AnySession::Real(s) => s.set_turn_tail_snapshot(port),
            AnySession::Fake(s) => s.set_turn_tail_snapshot(port),
        }
    }

    fn set_turn_route(&mut self, route: Option<Value>) {
        match self {
            AnySession::Real(s) => s.set_turn_route(route),
            AnySession::Fake(s) => s.set_turn_route(route),
        }
    }

    /// 折叠价值裁定器热替换(None = 卸载;保存决策设置即生效)
    fn set_value_judge_opt(
        &mut self,
        port: Option<Arc<dyn liuma_agent_loop::value_judge::ValueJudge>>,
    ) {
        match self {
            AnySession::Real(s) => s.set_value_judge_port(port),
            AnySession::Fake(s) => s.set_value_judge_port(port),
        }
    }

    /// 装配当前模型上下文窗口(自动折叠阈值/保留尾 + stats 同源)
    fn set_context_window(&mut self, window: u64) {
        match self {
            AnySession::Real(s) => s.set_context_window(window),
            AnySession::Fake(s) => s.set_context_window(window),
        }
    }

    /// hooks 桥热替换(None = 卸载;保存配置即生效,turn 边界换装)
    fn set_hook_port_opt(&mut self, port: Option<Arc<dyn liuma_agent_loop::hooks::HookPortObj>>) {
        match port {
            Some(p) => self.set_hook_port(p),
            None => match self {
                AnySession::Real(s) => s.clear_hook_port(),
                AnySession::Fake(s) => s.clear_hook_port(),
            },
        }
    }

    fn pending_plan(&self) -> Option<String> {
        match self {
            AnySession::Real(s) => s.pending_plan(),
            AnySession::Fake(s) => s.pending_plan(),
        }
    }

    fn set_steer_buf(&mut self, buf: Arc<Mutex<VecDeque<SteerInput>>>) {
        match self {
            AnySession::Real(s) => s.set_steer_buf(buf),
            AnySession::Fake(s) => s.set_steer_buf(buf),
        }
    }

    /// 下一 turn 输入的来源染色(结算通知;转发引擎,消费见 engine)
    fn set_input_source(&mut self, source: Option<Value>) {
        match self {
            AnySession::Real(s) => s.set_input_source(source),
            AnySession::Fake(s) => s.set_input_source(source),
        }
    }

    fn set_context_provider(
        &mut self,
        provider: Box<
            dyn Fn() -> Option<(String, Vec<liuma_agent_loop::ContextSection>)> + Send + Sync,
        >,
    ) {
        match self {
            AnySession::Real(s) => s.set_context_provider(provider),
            AnySession::Fake(s) => s.set_context_provider(provider),
        }
    }

    fn restore_projection(&mut self) {
        match self {
            AnySession::Real(s) => s.restore_projection(),
            AnySession::Fake(s) => s.restore_projection(),
        }
    }

    fn set_instructions_provider(&mut self, provider: liuma_agent_loop::InstructionsProvider) {
        match self {
            AnySession::Real(s) => s.set_instructions_provider(provider),
            AnySession::Fake(s) => s.set_instructions_provider(provider),
        }
    }

    fn set_skill_catalog_provider(&mut self, provider: liuma_agent_loop::SkillCatalogProvider) {
        match self {
            AnySession::Real(s) => s.set_skill_catalog_provider(provider),
            AnySession::Fake(s) => s.set_skill_catalog_provider(provider),
        }
    }

    fn set_skill_gesture_provider(&mut self, provider: liuma_agent_loop::SkillGestureProvider) {
        match self {
            AnySession::Real(s) => s.set_skill_gesture_provider(provider),
            AnySession::Fake(s) => s.set_skill_gesture_provider(provider),
        }
    }
}

/// 提交模式:queue = 追加为下一 turn;steer = 注入运行中 turn
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptMode {
    Queue,
    Steer,
}

/// 队列条目变更动作(edit / remove / steer)
enum QueueAction {
    /// 替换待运行条目文本(仅 text)
    Edit(String),
    /// 移除待运行条目
    Remove,
    /// 移除并注入运行中 turn(仅 running 且条目在 next-turn 时可用)
    Steer,
}

/// 泵任务输入(worker 拆分后:泵 = 队列/模式调度,驱动 = turn 执行)
enum Job {
    /// 一条提交消息(队列或 steer;id 为宿主预分配的持久消息 id;
    /// images/files = 已准入的持久附件引用)
    Prompt {
        id: String,
        text: String,
        images: Vec<liuma_attachment::ImageAttachmentRef>,
        files: Vec<liuma_attachment::FileAttachmentRef>,
        mode: PromptMode,
        /// 4a 注入上下文(transient,仅本 prompt;不入 durable splice)。
        /// 驱动并入注入数组交引擎,在用户消息**之后**落档为 user/message。
        contexts: Vec<Value>,
    },
    /// 队列条目变更(需应答;错误码:queue-item-not-found /
    /// steer-unavailable / queue-edit-non-text)
    UpdateQueue {
        item_id: String,
        action: QueueAction,
        reply: oneshot::Sender<Result<Value, RpcError>>,
    },
    /// 子代理结算通知(宿主内部注入,不经 client RPC)。走 steer
    /// 通道:父空闲 → 驱动弹出作为 turn 输入(followup 唤醒);
    /// 父忙碌 → 引擎 step 边界认领(steer 注入)。source 染色随
    /// user/message 落档,桌面凭 kind=subagent-settled 渲染通知卡。
    Notice {
        id: String,
        text: String,
        source: Value,
    },
    /// 模式切换(standard / plan;经驱动通道执行,与 turn 串行)
    SetMode(String),
    /// 沙箱访问模式切换(经驱动通道落档 sandbox/mode;与 turn 串行)
    SetPermission(String),
    /// 会话路由切换(经驱动通道落档 route/selection + 注入事实层;
    /// reply = 驱动落档回执,调用方收到后才 detach 重装配)
    SetRoute {
        provider: String,
        model: String,
        reply: oneshot::Sender<Result<(), RpcError>>,
    },
    /// 审批策略切换(经驱动通道落档 approval/policy;与 turn 串行)
    SetApproval(String),
    /// 标题落档(title/set;source = fallback/provider/user,user 钉住)
    SetTitle {
        title: String,
        source: String,
        reply: oneshot::Sender<Result<(), RpcError>>,
    },
    /// 标题辅助请求审计(title/llm_request;派发前落档)
    TitleLlmRequest {
        route: Value,
        messages: Vec<Value>,
        reply: oneshot::Sender<Result<(), RpcError>>,
    },
    /// 手动压缩(/compact;经驱动通道执行,与 turn 串行——turn 中受理
    /// 即排队,turn 结束后压)
    Compact,
}

/// 驱动任务控制命令(泵 → 驱动;与 turn 串行——驱动只在 turn 间隙处理)
#[allow(clippy::enum_variant_names)]
enum DriverCmd {
    /// 模式切换(session/mode 落档 + 广播)
    SetMode(String),
    /// 沙箱访问模式切换(sandbox/mode 落档 + 广播)
    SetPermission(String),
    /// 会话路由切换(route/selection 落档 + 广播 + 事实层注入)
    SetRoute {
        provider: String,
        model: String,
        reply: oneshot::Sender<Result<(), RpcError>>,
    },
    /// 审批策略切换(approval/policy 落档 + 广播)
    SetApproval(String),
    /// 标题落档(title/set 落档 + 广播 + title 投影帧)
    SetTitle {
        title: String,
        source: String,
        reply: oneshot::Sender<Result<(), RpcError>>,
    },
    /// 标题辅助请求审计(title/llm_request 落档)
    TitleLlmRequest {
        route: Value,
        messages: Vec<Value>,
        reply: oneshot::Sender<Result<(), RpcError>>,
    },
    /// hooks 桥热替换(保存配置即生效,turn 边界换装;None = 卸载)
    SetHooks(Option<Arc<dyn liuma_agent_loop::hooks::HookPortObj>>),
    /// 折叠价值裁定器热替换(决策场景开关;None = 卸载)
    SetValueJudge(Option<Arc<dyn liuma_agent_loop::value_judge::ValueJudge>>),
    /// 手动压缩(/compact;摘要调用可达分钟级,驱动侧 await)
    Compact,
}

/// 队列态(进程内权威快照经 session/queue 帧下发)。
/// 持久化(durable inbox):全部变更以 `agent/inbox/spliced` 事件落档
/// (泵任务提交),冷附着时 [`replay_inbox`] 折叠日志重建未消费条目
struct QueueState {
    /// 待运行(next-turn)条目,按序
    pending: VecDeque<PendingItem>,
    /// 运行中 turn 的中途输入(next-step;驱动开 turn 前优先认领;
    /// 独立 Arc = 引擎 step 边界认领的共享入口)
    steer: Arc<Mutex<VecDeque<SteerInput>>>,
    /// 当前是否有 turn 在跑(steer-unavailable 检查)
    running: bool,
}

/// 一条待运行(next-turn)队列条目
struct PendingItem {
    /// 持久消息 id(队列帧 / 认领 splice / user/message 共用)
    id: String,
    /// 文本内容
    text: String,
    /// 图片附件(持久引用;空 = 纯文本条目,可编辑)
    images: Vec<liuma_attachment::ImageAttachmentRef>,
    /// 文件附件(持久引用;非空 = 不可编辑)
    files: Vec<liuma_attachment::FileAttachmentRef>,
    /// 4a 注入上下文(transient;durable splice 重建时为空)——仅驱动认领后
    /// 在 turn/start 前 commit,不持久化。
    contexts: Vec<Value>,
}

/// 附着态(OnceLock 一次性装配)
/// 会话文件追加锁表(冷路径互斥;attach 装配窗口与冷追加互斥)。
/// 冷落档(文件尾读 + append)与驻留汇(日志锁内写盘)是两个写者域:
/// 冷侧必须持本锁
#[derive(Default)]
struct AppendLocks(Mutex<HashMap<String, Arc<Mutex<()>>>>);

impl AppendLocks {
    /// 取(或建)某会话的追加锁
    fn lock_for(&self, id: &str) -> Arc<Mutex<()>> {
        let mut map = self.0.lock_recover();
        map.entry(id.to_string()).or_default().clone()
    }
}

struct SlotInner {
    queue_tx: mpsc::UnboundedSender<Job>,
    driver_cmd: mpsc::UnboundedSender<DriverCmd>,
    /// 驱动唤醒(泵在提交后 notify;驱动在空闲时等待)
    wake: Arc<Notify>,
    /// 队列态(泵与驱动共享;驱动 turn 前 pop,泵变更 + 发帧)
    qs: Arc<Mutex<QueueState>>,
    cancel: CancelToken,
    log: Arc<Mutex<EventLog>>,
    /// 轨迹增量折叠(驻留台账;驱动单写,RPC 只读快照。恢复式锁:
    /// 后台 panic 不连坐,连续性由 seq 补喂守卫)。
    /// `Arc` 而非裸 `Mutex`:宿主事件汇([`hook_event_sink`])要让带外
    /// 落档的事件也推出轨迹增量,而该闭包需 `'static` 捕获
    traj: Arc<Mutex<crate::trajectory::TrajectoryFolder>>,
    /// 槽已摘除(detach):旧泵/驱动任务对后续 Job/命令弃处理,防以
    /// 冻结高水位的旧 log 追加(重挂后双写)
    closed: std::sync::atomic::AtomicBool,
    /// 决策模型运行面(设置文件 decision 区 enabled 才有;哨兵/守卫/评审员
    /// 的端口与场景配置来源;fake 会话 None)
    decision: Option<DecisionRuntime>,
    /// 直播统计跨 turn 复用:认领/压缩时按 `bd.next_seq()` 补洞,turn 内
    /// sink 增量喂入——替代每次认领的逐事件全量重建(长会话 O(n) 分配)。
    /// 恢复式锁(后台 panic 不连坐;丢失即回落全量重建,无正确性依赖)
    live: Mutex<LiveStats>,
}

/// 决策模型每会话运行面(attach 装配;端口/端点随 attach,场景开关
/// 可热替换——设置页保存即经 [`AppHost::upsert_decision_settings`] 更新)
struct DecisionRuntime {
    port: Arc<dyn liuma_decision::DecisionPort>,
    /// 场景配置快照(Mutex:设置保存热替换;读侧 clone 快照不跨 await)
    settings: Mutex<liuma_app::DecisionSettings>,
}

/// 会话槽:冷(仅文件)→ 附着(worker 驱动)
struct SessionSlot {
    id: String,
    path: PathBuf,
    inner: std::sync::OnceLock<SlotInner>,
    running: std::sync::atomic::AtomicBool,
    /// 装配单飞闸:open_session 瞬间 history/stats/锚点索引三路并发
    /// 打到同一冷会话,窗口必须互斥——后到者在闸上等,前者装完直接
    /// 复用。无闸时两路同时进装配,各自 load_log/开 backend,输家在
    /// OnceLock 认输处静默弃装配:双倍装配开销之外,输家路径上的
    /// 瞬态失败(凭据/传输/工具组装)会把本可复用的旁路调用
    /// (session_anchor_index 等)一起拖死(桌面锚点栏静默落空)
    assembly: Mutex<()>,
    /// 进入装配窗口的计数(单飞回归锁观测面;固定 = 冷附着恰一次)
    assembly_started: std::sync::atomic::AtomicUsize,
}

impl SessionSlot {
    /// 已装配的内层(可失败)。
    ///
    /// 不变式是「[`AppHost::attach`] 成功返回 ⇒ inner 已设置」,由结构保证
    /// (attach 只在装配完成后返回);但调用方从槽里取 inner 时并未经过
    /// attach 的类型签名——槽是共享的,可能被并发的 detach 清空,也可能因
    /// 装配中途失败而停在未设置态。此处把它降级为可归因错误(而非进程内
    /// panic):调用方拿到的是「哪个会话没装配上」,比一句 expect 更能定位
    /// 问题,也让宿主在异常态下仍可响应其它请求。
    fn inner(&self) -> Result<&SlotInner, RpcError> {
        self.inner
            .get()
            .ok_or_else(|| RpcError::internal(format!("会话 {} 未完成装配(inner 缺失)", self.id)))
    }
}

/// 未决交互(plan 审批 / ask 问答 / 沙箱升级审批):kind 决定应答判别与
/// 回填形态,respond match 穷尽(编译期锁住路由,替代字符串判别)
struct PendingInteraction {
    kind: PendingKind,
    /// 重放用的请求帧(mux 重连时同 rpcId 重发)
    frame: ServerRequest,
}

enum PendingKind {
    /// 计划审批应答(QuestionAnswer 三元;approve_label 应答判别)
    Plan {
        approve_label: String,
        tx: oneshot::Sender<QuestionAnswer>,
    },
    /// ask_user_question 应答(工具结果 JSON 文本)
    Ask {
        tx: oneshot::Sender<Result<String, String>>,
    },
    /// ask 超时后的 continued 态:原 tool-call 已回填 pending 结果,
    /// 迟到应答经 steer 通道注入(notice);不可取消,只可作答
    AskContinued {
        questions: Vec<liuma_tools::QuestionItem>,
        call_id: String,
    },
    /// 沙箱升级审批裁决
    Approval {
        tx: oneshot::Sender<liuma_tools::ApprovalOutcome>,
    },
}

/// 计划审批应答
enum QuestionAnswer {
    /// 批准(plan/approved + 回 standard)
    Approve,
    /// 拒绝(仅回 standard;feedback = 选项②「否,并告诉它应该如何做
    /// 不同」的行内输入,宿主经引导轮直送模型;「跳过」= None)
    Decline { feedback: Option<String> },
    /// 取消(ok:false 应答)
    Cancel,
}

/// plan 审批终局(plan_question 返回;驱动侧据此注入引导轮)
enum PlanReviewOutcome {
    /// 批准(plan/approved 已落档,回 standard)
    Approved,
    /// 拒绝(已回 standard;feedback = 选项②行内输入)
    Declined { feedback: Option<String> },
    /// 取消(去聊天里说;plan/cancelled 已落档)
    Cancelled,
}

/// 一条消息反馈(按 assistant messageId 定位)。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageFeedbackItem {
    /// 目标 assistant 消息的持久 id(engine 落档 v7)
    pub message_id: String,
    /// 赞/踩(positive / negative)
    pub rating: String,
    /// 备注(可选;trim 非空,≤ max_note_bytes)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 乐观锁 token(put/delete 的 ifVersion 比对;改一次换新)
    pub version: String,
    /// 创建/更新时间戳(ms)
    /// 创建时间戳(ms)
    pub created_at: i64,
    /// 更新时间戳(ms)
    pub updated_at: i64,
}

/// 消息反馈 sidecar(per-session
/// JSON 文件,与 session 日志分离,不发给模型)。put/delete 带 ifVersion 乐观锁。
#[derive(Debug, Clone)]
pub struct MessageFeedbackStore {
    root: PathBuf,
    /// 备注字节上限(8192)
    max_note_bytes: usize,
}

impl MessageFeedbackStore {
    /// 以反馈根构建(~/.liuma/feedback)
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            max_note_bytes: 8192,
        }
    }

    fn path(&self, session_id: &str) -> PathBuf {
        self.root
            .join(format!("{}.json", session_id.replace('/', "-")))
    }

    fn load(&self, session_id: &str) -> Vec<MessageFeedbackItem> {
        std::fs::read_to_string(self.path(session_id))
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<MessageFeedbackItem>>(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, session_id: &str, items: &[MessageFeedbackItem]) {
        let _ = std::fs::create_dir_all(&self.root);
        let data = serde_json::to_string(items).unwrap_or_default();
        let _ = std::fs::write(self.path(session_id), data);
    }

    /// list:某 session 的全部反馈
    pub fn list(&self, session_id: &str) -> Vec<MessageFeedbackItem> {
        self.load(session_id)
    }

    /// put:新增/更新一条反馈。`if_version` = 期望当前值(Some=必须匹配旧值才
    /// 写;None=必须不存在才写,即新增——compare-and-swap 语义)。返回写入后的条目;
    /// 冲突返回 Err("version-conflict")。
    pub fn put(
        &self,
        session_id: &str,
        message_id: &str,
        rating: &str,
        note: Option<&str>,
        if_version: Option<&str>,
    ) -> Result<MessageFeedbackItem, String> {
        if !matches!(rating, "positive" | "negative") {
            return Err("rating 必须为 positive/negative".into());
        }
        let note = note.map(|n| n.trim()).filter(|n| !n.is_empty());
        if let Some(n) = note
            && n.len() > self.max_note_bytes
        {
            return Err("note-too-large".into());
        }
        let mut items = self.load(session_id);
        let now = now_ms() as i64;
        let idx = items.iter().position(|i| i.message_id == message_id);
        match (idx, if_version) {
            (Some(i), Some(ver)) if items[i].version == ver => {
                // 更新
                let mut it = items[i].clone();
                it.rating = rating.to_string();
                it.note = note.map(String::from);
                it.version = Uuid::now_v7().to_string();
                it.updated_at = now;
                items[i] = it.clone();
                self.save(session_id, &items);
                Ok(it)
            }
            (Some(_), _) => Err("version-conflict".into()),
            (None, None) => {
                // 新增
                let it = MessageFeedbackItem {
                    message_id: message_id.into(),
                    rating: rating.into(),
                    note: note.map(String::from),
                    version: Uuid::now_v7().to_string(),
                    created_at: now,
                    updated_at: now,
                };
                items.push(it.clone());
                self.save(session_id, &items);
                Ok(it)
            }
            (None, Some(_)) => Err("version-conflict".into()),
        }
    }

    /// delete:删除某条反馈(if_version 须匹配当前值)。成功 = Ok(被删条目)。
    pub fn delete(
        &self,
        session_id: &str,
        message_id: &str,
        if_version: &str,
    ) -> Result<MessageFeedbackItem, String> {
        let mut items = self.load(session_id);
        let Some(i) = items.iter().position(|it| it.message_id == message_id) else {
            return Err("version-conflict".into());
        };
        if items[i].version != if_version {
            return Err("version-conflict".into());
        }
        let removed = items.remove(i);
        self.save(session_id, &items);
        Ok(removed)
    }
}

/// 一条 slash 命令描述(host 注册表形态)。
/// 命令名 lowercase 无前导斜杠;`input` 可带 hint(参数 ghost text)。
#[derive(Debug, Clone, PartialEq)]
pub struct CommandDescriptor {
    /// 命令名(lowercase,无 `/`;`/^[a-z][a-z0-9_-]*$/`)
    pub name: &'static str,
    /// 描述(菜单展示)
    pub description: &'static str,
    /// 参数 hint(Some = leadingInput,可 claim 补参数;None = 无参 execute)
    pub hint: Option<&'static str>,
}

/// 内置命令目录(host 注册表;静态声明 + AppHost 执行分派)。
/// 命令选中 → `AppHost::execute_command`(host 直接执行,非发模型)。
pub fn builtin_commands() -> Vec<CommandDescriptor> {
    vec![
        CommandDescriptor {
            name: "plan",
            description: "进入或退出计划模式",
            // 无 hint = 菜单点击立即执行(进计划模式,chip 随回声点亮);
            // off/首条任务走手打斜杠:/plan off、/plan <任务>
            hint: None,
        },
        CommandDescriptor {
            name: "compact",
            description: "压缩以上对话内容",
            hint: None,
        },
        CommandDescriptor {
            name: "export",
            description: "导出本会话日志为 ZIP 归档",
            hint: None,
        },
        CommandDescriptor {
            name: "goal",
            description: "查看或设置长期任务的目标",
            hint: Some("[clear | 目标文本]"),
        },
    ]
}

/// 应用宿主:多会话注册表 + 下行总线 + 未决交互表
pub struct AppHost {
    /// 启动工作区(--workspace;仅引导期兜底,默认工作区权威 = 清单第 0 位)
    workspace: PathBuf,
    /// 工作区清单(默认 + 添加;名称 = basename)
    workspaces: std::sync::RwLock<Vec<PathBuf>>,
    /// 会话根(~/.liuma/sessions)
    sessions_root: PathBuf,
    fake: bool,
    api_key: String,
    /// 装配默认(model/dialect/prompt;workspace 级 liuma.toml 在 attach 时读)
    base: Resolved,
    sessions: std::sync::RwLock<HashMap<String, Arc<SessionSlot>>>,
    /// 冷路径文件追加锁(见 [`AppendLocks`])
    append_locks: AppendLocks,
    /// 驻留子代理认领集(防双挂:同一子会话同时至多一个驻留任务)
    live_children: Mutex<std::collections::HashSet<String>>,
    /// 子代理注册表 jobs 源(父会话 id → 弱引用;registry 随工具释放)
    jobs_sources: Mutex<HashMap<String, liuma_tools::subagent::WeakRegistry>>,
    /// shell job 注册表源(父会话 id → 弱引用;状态变化 → 重广播
    /// 合并 session/jobs 帧)。单注册表化后所有条目指向同一宿主级
    /// 实例([`Self::jobs`]),本表仅承担「哪些父会话在场」的登记
    shell_job_sources: Mutex<HashMap<String, liuma_tools::WeakJobsRegistry>>,
    /// 宿主级唯一 shell job 注册表(父与子代理的 bash/jobs 工具共享;
    /// 记录带 owner 归属,子代理后台任务由此入宿主帧桥)
    jobs: liuma_tools::JobsRegistry,
    /// job 生命周期落档种子(父会话 id → jobId → 帧状态;diff 基线,
    /// 缺省从日志 fold 播种——host 重启后首帧不得把历史任务重记 spawned)
    job_frame_seeds: Mutex<HashMap<String, HashMap<String, String>>>,
    /// 子会话事件翻译器(按子会话持计数器状态,translate→mux 实时流)
    subagent_translators: Mutex<HashMap<String, Translator>>,
    /// 用户级设置(~/.liuma/settings.yaml;setter 落盘与冷装配读取)
    settings: SettingsStore,
    /// provider 传输面指纹(api_key/base_url/dialect;上次同步快照):
    /// 变更检测基准——key 热生效 = 指纹 diff → 受影响空闲会话 detach,
    /// 下次 prompt 以新凭据重装配
    provider_fp: Mutex<ProviderFp>,
    /// 会话 → 模型覆盖(空 = 用默认;切换时 detach,下次 prompt 重装配)
    model_overrides: std::sync::RwLock<HashMap<String, String>>,
    /// 会话 → preset 覆盖(standard / minimal / 工作区自定义)
    preset_overrides: std::sync::RwLock<HashMap<String, String>>,
    /// 会话 → 推理等级覆盖(low / high / max;空 = 默认)
    effort_overrides: std::sync::RwLock<HashMap<String, String>>,
    /// 已并入覆盖 sidecar 的工作区(projectKey;每工作区进程内只读盘一次)
    overrides_loaded: std::sync::RwLock<std::collections::HashSet<String>>,
    /// 会话 → 重命名标题(持久化 .liuma/titles.json;优先于首条投影)。
    /// LLM 语义标题(4b)也写入此映射——手动 rename 随时覆盖,二者不冲突。
    titles: std::sync::RwLock<HashMap<String, String>>,
    /// 清单派生事实缓存(日志路径 → stat 指纹 + 派生值)。
    /// list_sessions 对每个日志全文 read_to_string 仅为 blank 判定 +
    /// 首条标题提取,桌面 13 个触发面高频重拉——稳态 13 次 × 全清单
    /// 全文件读放大为 N 次 stat。stat 未变直接复用;append 即 len/mtime
    /// 变化自然失效
    list_cache: Mutex<HashMap<PathBuf, ListFacts>>,
    /// LLM 标题生成中的会话集(去重:并发 turn 启动的重复生成只一个在跑;
    /// 以 in-flight 集合实现生成结果的覆盖/替换语义)
    title_gen_inflight: Mutex<std::collections::HashSet<String>>,
    mux: broadcast::Sender<ServerRequest>,
    host: broadcast::Sender<ServerRequest>,
    pending: Mutex<HashMap<String, PendingInteraction>>,
    /// MCP server 最近一次连接状态(server id → (status, error);端口回调更新)
    mcp_status: Mutex<HashMap<String, (String, String)>>,
    /// MCP 宿主级端口池(server id → 端口;所有会话共享一条连接,保存即生效)
    mcp_pool: liuma_mcp::McpPoolPort,
    /// MCP 端口句柄(id → 配置快照 + cancel;sync 换代对比与停机用)
    mcp_handles: Mutex<HashMap<String, McpPortHandle>>,
    /// MCP 连接任务后台 runtime(宿主同步方法可被无 tokio 上下文的线程
    /// 直调——桌面 GPUI 回调;连接任务锚宿主而非调用方 runtime)
    mcp_rt: tokio::runtime::Handle,
    /// skill 服务(宿主级共享;发现/缓存/`skill` 工具数据源,
    /// 会话按 cwd 查询)
    skills: Arc<liuma_skill::SkillService>,
    /// 仅保活:mcp_rt 为自建 runtime 时持有到宿主销毁
    #[allow(dead_code)]
    mcp_rt_keepalive: Option<tokio::runtime::Runtime>,
    /// fake 模式脚本(每次 stream 调用消费一段;测试注入)
    fake_script: Mutex<Vec<Vec<LlmEvent>>>,
    /// fake 会话追加原生工具(测试缝:注入待测工具面,如 bash+jobs;
    /// 每次非子代理 fake attach 取走全部,真实装配路径不消费)
    fake_extra_tools: Mutex<Vec<Box<dyn liuma_agent_loop::tools::ToolPortObj>>>,
    /// fake 模式 LLM 标题输出(测试注入;None = fake 不生成标题,保持回退)。
    /// 真实模式走 `build_raw_transport` 的一次请求,不经此字段。
    fake_title: Mutex<Option<String>>,
    /// provider 模型清单探测缓存(provider id → 清单;键缺席 = 未探测,
    /// 空 Vec = 显式配置之外的探测失败已被刷新写入)
    models_cache: Mutex<HashMap<String, Vec<String>>>,
    /// 全局检索索引(~/.liuma/search.db;懒建——首次检索时打开)
    search: tokio::sync::Mutex<Option<liuma_host::search::SearchIndex>>,
    /// 消息反馈 sidecar(~/.liuma/feedback;per-session JSON,与日志分离)
    feedback: MessageFeedbackStore,
    /// 图片附件对象存储(~/.liuma/attachments/v1;prompt 准入 /
    /// 历史图读取 / 请求期字节来源 / 导出 ZIP 同一权威)
    attachments: liuma_attachment::AttachmentStore,
}

/// fake 演示用的模型清单(演示数据;真实模式不落此分支)
fn demo_models() -> Vec<String> {
    vec!["deepseek-v4-flash".into(), "deepseek-v4-pro".into()]
}

/// MCP 端口句柄:sync 用来对比配置是否变更(变更 → 重启端口)并持有
/// 停机令牌(禁用/移除/替换时 cancel)
struct McpPortHandle {
    config: liuma_mcp::McpServerConfig,
    cancel: CancelToken,
}

/// settings 条目 → 端口配置(纯映射;url 在场 = streamable-http)
fn mcp_config_of(entry: &crate::settings::McpServerEntry) -> liuma_mcp::McpServerConfig {
    let transport = if entry.is_http() {
        liuma_mcp::McpTransport::StreamableHttp {
            url: entry.url.clone().unwrap_or_default(),
            headers: entry.headers.clone(),
        }
    } else {
        liuma_mcp::McpTransport::Stdio {
            command: entry.command.clone(),
            args: entry.args.clone(),
            env: entry.env.clone(),
            cwd: entry.cwd.as_ref().map(PathBuf::from),
        }
    };
    liuma_mcp::McpServerConfig {
        server_name: entry.id.clone(),
        transport,
        tool_call_timeout: Duration::from_millis(entry.tool_call_timeout_ms.unwrap_or(60_000)),
    }
}

/// liuma-host AttachmentStore → liuma-mcp ImageStorePort 适配(MCP 图片桥
/// 落存口;准入/原子性由 AttachmentStore.save_images 自带)
struct McpImageStore {
    store: liuma_attachment::AttachmentStore,
}

impl liuma_mcp::ImageStorePort for McpImageStore {
    fn save(
        &self,
        images: Vec<liuma_mcp::BridgeImageInput>,
    ) -> Result<Vec<liuma_attachment::ImageAttachmentRef>, String> {
        let inputs = images
            .into_iter()
            .map(|i| liuma_attachment::SaveImage {
                data: i.data,
                media_type: i.media_type,
                name: i.name,
            })
            .collect::<Vec<_>>();
        self.store
            .save_images(&inputs, 0, 0)
            .map_err(|e| e.to_string())
    }
}

/// 演示回声脚本(--fake 演示模式且未注入测试脚本时,按会话生成):
/// 固定回声 + 模拟用量(状态栏/上下文圆环在演示环境可见;真实模式由
/// provider 返回)。首段为 mermaid 渲染演示(流式分块,闭合围栏前显示
/// 源码、闭合瞬间转图),其余 19 段回声——多轮可用,不跨会话共享
fn demo_fake_segments() -> Vec<Vec<LlmEvent>> {
    let mut segments: Vec<Vec<LlmEvent>> = vec![mermaid_demo_segment()];
    segments.extend((0..19).map(|_| echo_segment()));
    segments
}

/// 常规回声段:固定回声 + 模拟用量(状态栏/上下文圆环在演示环境可见)
fn echo_segment() -> Vec<LlmEvent> {
    vec![
        LlmEvent::Chunk("(fake echo) ".into()),
        LlmEvent::AssistantMessage(json!({
            "content": "(fake echo) 已收到;真实模式请去掉 --fake。"
        })),
        LlmEvent::Usage(json!({
            "input_tokens": 1200,
            "output_tokens": 300,
            "cached_tokens": 900,
            "ttftMs": 150,
        })),
        LlmEvent::Done,
    ]
}

/// mermaid 演示段(首段):`just desktop-run --fake` 的手动验收载体。
/// 分块流式覆盖(计划 Step 4):①闭合围栏前显示源码、闭合瞬间转图
/// (fig1);②故意失败的图回退为代码块(fig2——模型输出半成品时不是
/// bug 而是 fallback);③超宽图横向滚动(fig3,14 节点链);中文标签。
fn mermaid_demo_segment() -> Vec<LlmEvent> {
    const CHUNKS: [&str; 6] = [
        "这是 mermaid 渲染演示:中文窄图 / 失败回退 / 超宽横向滚动。",
        "\n\n```mermaid\nflowchart LR\n    A[阅读设计文档] --> B{方案可行?}\n    B -->|是| C1[多会话装配层]\n    B -->|否| C2[回退测试]\n    C1 & C2 --> D[WASM 组件]\n",
        "```\n",
        "\n```mermaid\nclassDiagram\n    class\n```\n",
        "\n```mermaid\nflowchart LR\n    N0[0] --> N1[1] --> N2[2] --> N3[3] --> N4[4] --> N5[5] --> N6[6] --> N7[7] --> N8[8] --> N9[9] --> N10[10] --> N11[11] --> N12[12] --> N13[13]\n```\n",
        "\n演示结束;真实模式请去掉 --fake。\n",
    ];
    let full = CHUNKS.concat();
    let mut events: Vec<LlmEvent> = CHUNKS
        .iter()
        .map(|c| LlmEvent::Chunk((*c).into()))
        .collect();
    events.push(LlmEvent::AssistantMessage(json!({ "content": full })));
    events.push(LlmEvent::Usage(json!({
        "input_tokens": 1200,
        "output_tokens": 300,
        "cached_tokens": 900,
        "ttftMs": 150,
    })));
    events.push(LlmEvent::Done);
    events
}

/// 重命名标题持久化文件(workspace `.liuma/` 内,JSON 对象)。
/// **只读遗留**:标题写路径已退役(title/set 事件落会话日志),本文件
/// 仅为存量会话的回落显示层保留
const TITLES_FILE: &str = ".liuma/titles.json";

/// liuma 会话根(env `LIUMA_HOME` 覆盖;默认 `~/.liuma`)
pub fn default_liuma_root() -> PathBuf {
    if let Some(h) = std::env::var_os("LIUMA_HOME") {
        return PathBuf::from(h);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    PathBuf::from(home).join(".liuma")
}

/// 根目录不可为工作区:GUI 进程 cwd 不可控(Finder/Dock 启动 = `/`,
/// Windows 盘根同理),根作工作区即全盘可写沙箱。检测特征为
/// `parent() == None`(posix `/` 与 Windows 盘根一致),命中回落 home。
pub fn sanitize_workspace_root(ws: PathBuf) -> PathBuf {
    if ws.parent().is_some() {
        return ws;
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    let home = PathBuf::from(home);
    warn!("workspace 根目录不可用作工作区,回落 {}", home.display());
    home
}

/// 最近注册的工作区(settings 工作区注册表首个存在目录;GUI 启动默认)。
/// 进程 cwd 不可作 GUI 默认(Finder/Dock 启动时为 `/`)。注册表空或
/// 目录缺席 = `None`,调用方回落 home。
pub fn recent_registered_workspace() -> Option<PathBuf> {
    recent_registered_workspace_at(&default_liuma_root())
}

/// [`recent_registered_workspace`] 的会话根注入变体(测试隔离 ~/.liuma)
pub fn recent_registered_workspace_at(sessions_root: &Path) -> Option<PathBuf> {
    SettingsStore::open(sessions_root.join("settings.yaml"))
        .read()
        .workspace_paths
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_dir() && p.parent().is_some())
}

/// 生效路由:provider 与 model 恒成对出自同一来源([`AppHost::route_for`])
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// provider 注册表条目(装配走它的 base_url/dialect/凭据)
    pub provider: ProviderEntry,
    /// 模型标识
    pub model: String,
}

/// provider 传输面指纹表(provider id → api_key/base_url/dialect 快照;
/// 热生效的变更检测基准)
type ProviderFp = HashMap<String, (Option<String>, String, String)>;

/// 项目目录键:
/// 路径分隔符(`/` `\` `:`)→ `-`(连续折叠),危险码点 `~XXXX` 转义,
/// 去前导 `-`,包 `--…--`,截断 251 字符;空路径 → `root`。
/// 例:`/Volumes/DATA/projects/quant-forge` → `--Volumes-DATA-projects-quant-forge--`
fn project_key(cwd: &str) -> String {
    let mut readable = String::new();
    let mut separator_run = false;
    for ch in cwd.chars() {
        if ch == '/' || ch == '\\' || ch == ':' {
            if !separator_run {
                readable.push('-');
            }
            separator_run = true;
        } else if ch != '~' && (ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')) {
            readable.push(ch);
            separator_run = false;
        } else {
            readable.push_str(&format!("~{:04X}", ch as u32));
            separator_run = false;
        }
    }
    let slug = readable.trim_start_matches('-').to_string();
    let slug: String = if slug.is_empty() {
        "root".to_string()
    } else {
        slug.chars().take(251).collect()
    };
    format!("--{slug}--")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 清单派生事实(stat 指纹 + 由日志全文派生的 blank/标题;见
/// [`AppHost::list_cache`])
struct ListFacts {
    len: u64,
    mtime: SystemTime,
    blank: bool,
    log_title: Option<String>,
    /// 日志内最后一条 `title/set` 的标题(标题事件真值;None = 无)
    set_title: Option<String>,
}

/// 单次全文读取派生 blank/标题(仅缓存 miss 与 stat 失败旁路走此路径)。
/// log_title = 首条 user/message 原文(派生回退);set_title = 最后一条
/// title/set(三源真值,单遍扫描取末条)
fn derive_list_facts(log: &Path) -> (bool, Option<String>, Option<String>) {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut blank = true;
    let mut log_title = None;
    let mut set_title = None;
    for line in text.lines() {
        if blank && line.contains("\"turn/start\"") {
            blank = false;
        }
        if log_title.is_none()
            && line.contains("\"user/message\"")
            && let Ok(v) = serde_json::from_str::<Value>(line)
        {
            log_title = v["data"]["content"].as_str().map(str::to_owned);
        }
        if line.contains("\"title/set\"")
            && let Ok(v) = serde_json::from_str::<Value>(line)
            && let Some(t) = v["data"]["title"].as_str().map(str::to_owned)
        {
            set_title = Some(t);
        }
    }
    (blank, log_title, set_title)
}

/// 权限 fold 数据源:驻留日志优先(锁内借用,零克隆零读盘——切回已驻留
/// 会话不再整档重解析),冷会话流式直读一次(load_log,布局盲)。
/// 两源同语义:append 先落盘后入内存(盘不落后于内存),repair 只补
/// tool/result、turn/end 类事件,不触碰权限 knob。
/// `f` 对打包日志 fold(借用面,免整表展开);None = 会话不存在或日志不可读。
fn with_session_events<T>(host: &AppHost, id: &str, f: impl FnOnce(&EventLog) -> T) -> Option<T> {
    // 驻留快路径:不触发装配(get_slot 非 attach),冷会话自然 miss
    if let Some(slot) = host.get_slot(id)
        && let Ok(inner) = slot.inner()
    {
        let log = inner.log.lock_recover();
        return Some(f(&log));
    }
    // 冷路径:流式直读(此前 EventStore::all() 全量 Vec = 大会话数百 MB
    // 瞬时展开,open_session 每次权限 fold 都吃这份高水位)
    let path = host.slot_path(id);
    let log = liuma_app::load_log(path.to_str()?).ok()?;
    Some(f(&log))
}

/// 会话血缘 header 文件路径(会话目录下;存 parent/origin)
fn session_header_path(slot: &Path) -> PathBuf {
    slot.join("header.json")
}

/// 读会话 header 血缘(parent/origin;无/损坏 = None)
fn read_session_header(slot: &Path) -> (Option<String>, Option<String>) {
    std::fs::read_to_string(session_header_path(slot))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map(|v| {
            (
                v["parentSessionId"].as_str().map(String::from),
                v["origin"].as_str().map(String::from),
            )
        })
        .unwrap_or((None, None))
}

/// 写会话 header 血缘(parent/origin),以会话目录为名(lazy 创建目录)
fn write_session_header(slot: &Path, parent: Option<&str>, origin: Option<&str>) {
    if std::fs::create_dir_all(slot).is_err() {
        return;
    }
    let mut m = serde_json::Map::new();
    if let Some(p) = parent {
        m.insert("parentSessionId".into(), Value::String(p.into()));
    }
    if let Some(o) = origin {
        m.insert("origin".into(), Value::String(o.into()));
    }
    let _ = std::fs::write(
        session_header_path(slot),
        serde_json::to_string(&Value::Object(m)).unwrap_or_default(),
    );
}

/// epoch 毫秒 → ISO-8601(WorkspaceView 时间字段;宿主侧墙钟)
fn iso8601(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86400);
    let (y, mo, d) = civil_from_days(days);
    let rem = secs.rem_euclid(86400);
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        ms % 1000
    )
}

/// epoch 天数 → 公历日期(Howard Hinnant civil_from_days)
fn civil_from_days(z: i64) -> (i64, u64, u64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 下行帧铸造(uuid rpcId;交互帧由调用方构造同 rpcId 帧)
fn frame(method: &str, payload: Value) -> ServerRequest {
    ServerRequest {
        r#type: "server-request".into(),
        rpc_id: Uuid::new_v4().to_string(),
        method: method.into(),
        payload,
    }
}

/// 会话事件帧
fn event_frame(session_id: &str, event: crate::proto::SessionEvent) -> Option<ServerRequest> {
    let payload = serde_json::to_value(SessionEventFrame {
        session_id: session_id.into(),
        event,
        view: None,
    })
    .ok()?;
    Some(frame("session/event", payload))
}

/// 从日志翻译并广播指定事件(append 后的回声;`seq=None` 时取最后一条)。
/// 与 turn 事件同一翻译表,计数器经全量预热。**必须传调用方刚 append
/// 的那条 seq**:此前「只翻最后一条」在 append→读日志的间隙被并发
/// append 插队时(SetMode 落档后紧随的入队 splice),回声永久丢失、
/// 桌面收不到 plan/mode。
///
/// 日志锁中毒不丢帧:EventLog 为纯内存结构,poison 不损数据(持锁方
/// 只是 panic 过),恢复继续读。此前 poison-else 静默吞回声且中毒是
/// 持久态,同进程后续全部回声连坐丢失。
fn broadcast_event(
    provider: &ProviderInfo,
    log: &Mutex<EventLog>,
    session_id: &str,
    mux: &broadcast::Sender<ServerRequest>,
    seq: Option<u64>,
) {
    let l = log.lock_recover();
    let mut tr = Translator::new(provider.clone());
    // 计数器预热走零分配 prime(仅推进状态字段):全量 translate 预热
    // 每事件构造 JSON 后丢弃,长会话是纯浪费(状态机判据同款,输出等价)
    l.for_each(|ev| {
        tr.prime(ev);
    });
    let target = match seq {
        Some(s) => l.get(s),
        None => l.iter().next_back(),
    };
    if let Some(ev) = target
        && let Some(event) = tr.translate(&ev)
        && let Some(f) = event_frame(session_id, event)
    {
        let _ = mux.send(f);
    }
}

/// 日志里最后一条 `session/mode` 经全量预热翻译成的控制终态帧
/// (baseline 用)。回声类帧与直播事件不同,丢段后没有「后续帧自然
/// 覆盖」——mux baseline 必须携带终态,客户端重同步后才能收敛。
fn mode_terminal_frame(
    provider: &ProviderInfo,
    log: &Mutex<EventLog>,
    session_id: &str,
) -> Option<ServerRequest> {
    let l = log.lock_recover();
    let mut tr = Translator::new(provider.clone());
    let mut target = None;
    l.for_each(|ev| {
        tr.translate(ev);
        if ev.r#type == "session/mode" {
            target = Some(ev.seq);
        }
    });
    let ev = target.and_then(|s| l.get(s))?;
    let event = tr.translate(&ev)?;
    event_frame(session_id, event)
}

/// 组 trajectory/delta 帧(records/requests upsert + total + lastSeq;
/// 桌面按 index/number 落库,lastSeq 供漂移守卫)
fn trajectory_delta_frame(
    session_id: &str,
    changes: &crate::trajectory::TrajectoryChanges,
    total: u64,
    last_seq: u64,
) -> ServerRequest {
    frame(
        "trajectory/delta",
        json!({
            "sessionId": session_id,
            "records": changes.records,
            "requests": changes.requests,
            "total": total,
            "lastSeq": last_seq,
        }),
    )
}

/// 直播统计推送态:用量聚合(`StatsAgg`)、构成增量(`BreakdownAcc`)
/// 与**事件翻译器**同生命周期——预热一次建好,sink 逐事件喂入。
/// 翻译器驻留于此:turn/step 计数必须跨认领连续(帧流键 `a:turn:step`
/// 供桌面定位流式节点),每认领新建会让第二轮起计数归 1,键撞上首轮
/// 节点就地改写(回复被吞);预热窗口与 `bd` 水位同步,首次认领从
/// seq 1 等价全史重建
#[derive(Default)]
struct LiveStats {
    agg: stats::StatsAgg,
    bd: crate::context::BreakdownAcc,
    translator: Option<Translator>,
}

/// 统计帧:事件属统计面即 apply 并推 `session/stats`(事件驱动,替代
/// 客户端轮询;chunk 等高频非统计事件不推)。构成三段走增量维护
/// (`BreakdownAcc` 顺序喂入 + O(1) 快照)——打包常驻后全量扫需展开
/// 整表,高频 stats 事件下不可接受。
///
/// turn 内 sink 与 **turn 外**的维护任务(手动压缩)共用:压缩的
/// `compaction/summary`/`compaction/stats` 不经过 turn 的引擎回调,只挂在
/// 那条回调上的推送会让占用卡停在压缩前——环停在上一次真实请求的用量、
/// 构成停在未折叠的全量,同一张卡两个口径。带外事件同理:bd 落后于
/// ev.seq(绕过 sink 落档)时先锁内补洞再喂,快照永不过期。
fn push_stats_frame(
    session_id: &str,
    log: &Mutex<EventLog>,
    mux: &broadcast::Sender<ServerRequest>,
    live: &mut LiveStats,
    provider_label: &str,
    context_window: u64,
    ev: &EventEnvelope,
) {
    // 补洞:带外事件绕过 sink(压缩收口/钩子桥落档)→ bd 出现 seq 缺口,
    // 锁内逐条补齐(均摊每回合至多一次,替代此前每 stats 事件全量扫)。
    // agg 同补:带外落的 compaction/stats 等统计事件若只喂 bd 不喂 agg,
    // 聚合面(占用/轮数)永久停在缺口前
    if ev.seq > live.bd.next_seq() {
        // 恢复式取锁:中毒也取回原值补洞(此前 let-chain 在中毒时静默
        // 跳过,聚合面永久停在缺口前)
        let l = log.lock_recover();
        for s in live.bd.next_seq()..ev.seq {
            if let Some(missed) = l.get(s) {
                if stats::StatsAgg::is_stats_event(&missed.r#type) {
                    live.agg.apply(&missed.r#type, missed.time, &missed.data);
                }
                live.bd.push(&missed);
            }
        }
    }
    // 每条事件都喂(构成面含非 stats 事件:消息/思考/工具结果皆计价)
    live.bd.push(ev);
    if !stats::StatsAgg::is_stats_event(&ev.r#type) {
        return;
    }
    live.agg.apply(&ev.r#type, ev.time, &ev.data);
    let b = live.bd.snapshot();
    let breakdown = stats::Breakdown {
        system_tokens: b.system_tokens,
        tools_tokens: b.tools_tokens,
        message_tokens: b.message_tokens,
    };
    let mut stats_json = live.agg.to_json(breakdown, context_window);
    // 最近完成轮桶(turn/end 收口即推,轮尾即时拿到本轮用量;无完成轮时缺键)
    if let Some(lt) = live.agg.last_turn_json(provider_label) {
        stats_json["lastTurn"] = lt;
    }
    let _ = mux.send(frame(
        "session/stats",
        json!({ "sessionId": session_id, "stats": stats_json }),
    ));
}

/// 直播热路径:喂入刚 COMMITTED 的事件(turn sink 顺序回调,seq 递增),
/// 有台账变更即广播 delta。锁内只折叠与组帧,mux 发送在锁外
fn feed_trajectory_delta(
    session_id: &str,
    traj: &Mutex<crate::trajectory::TrajectoryFolder>,
    ev: &EventEnvelope,
    mux: &broadcast::Sender<ServerRequest>,
) {
    let f = {
        let mut t = traj.lock_recover();
        if !t.feed(ev) {
            return;
        }
        let changes = t.take_changes();
        trajectory_delta_frame(session_id, &changes, t.total(), t.last_seq())
    };
    let _ = mux.send(f);
}

/// 补喂兜底:把 folder 缺的日志事件按 seq 喂齐(attach 暖机 / 驱动外
/// 落档 / RPC 读快照前),有变更即广播 delta。低频路径。
///
/// 锁序 **traj → log**(嵌套):全仓无 log→traj 反向持锁路径(append/
/// stats/repair 只持 log,fold 增量只持 traj),无环即无死锁。此前
/// 「先取批再喂」避免嵌套的代价是每批 owned 展开——46 万事件 ≈ 1.2s
/// (dev)且数百 MB 瞬时分配;`for_each_from` 借用直喂后仅剩折叠本身。
///
/// 变更**累积后只发一帧**:每有一条变更就发一个 `trajectory/delta`,
/// 桌面侧每帧一次 `notify()`——29 万事件重放会产生约 2000 帧,把主线程
/// 钉在「逐帧重绘」上。桌面按 index/number upsert,合并语义等价;
/// 载荷量级 = 驻留窗(≤2000 条)
fn sync_trajectory_from_log(
    session_id: &str,
    log: &Mutex<EventLog>,
    traj: &Mutex<crate::trajectory::TrajectoryFolder>,
    mux: &broadcast::Sender<ServerRequest>,
) {
    let mut merged = crate::trajectory::TrajectoryChanges::default();
    let total;
    let last_seq;
    {
        let mut t = traj.lock_recover();
        let cursor = t.last_seq();
        let l = log.lock_recover();
        // for_each_from O(1) 定位续扫(cursor+1 起),借用直喂零展开
        l.for_each_from(cursor + 1, |ev| {
            if t.feed(ev) {
                let changes = t.take_changes();
                merged.records.extend(changes.records);
                merged.requests.extend(changes.requests);
            }
        });
        total = t.total();
        last_seq = t.last_seq();
    }
    if merged.is_empty() {
        return;
    }
    let _ = mux.send(trajectory_delta_frame(session_id, &merged, total, last_seq));
}

/// 会话标题派生:首条 user/message 内容取回退标题
/// (`fallbackSessionTitle`:5 词 / 40 字节)。无消息 → None
/// (空串会遮蔽客户端的清单摘录投影——标题仅在真实存在时下发)。
/// 与手动 `rename`(`.liuma/titles.json`)叠加:本函数仅作无重命名时的回退。
fn title_of(events: &[EventEnvelope]) -> Option<String> {
    events
        .iter()
        .find(|e| e.r#type == "user/message")
        .and_then(|e| e.data["content"].as_str())
        .map(|s| crate::title::fallback_session_title(s, 5, 40))
        .filter(|t| !t.is_empty())
}

/// 4b:LLM 语义标题的 system prompt
/// (目标 5 词 / 10 汉字,base 默认)。
fn title_system_prompt() -> String {
    "Create a concise title for an AI coding-assistant session from the supplied human messages.\n\
Return only the title on one line, **in plain text of natural language**, with no quotes, \
prefix, explanation, Markdown, XML, or terminal control codes. No code is allowed.\n\
Use the language of the messages.\n\
Aim for about 5 words in non-CJK languages or 10 CJK characters."
        .to_string()
}

/// 4b:一次性零工具请求 header(零历史;仅模型与 system,temp 0)。
/// 思考档 off:标题是辅助一次性调用,推理无人消费纯增延迟——「off」
/// 表达层只对「有思考开关」的模型/方言生效,其余 no-op(不发字段)
fn title_request_header(model: &str) -> RequestHeader {
    RequestHeader {
        model: model.to_string(),
        system: title_system_prompt(),
        temperature: 0.0,
        reasoning_effort: Some("off".into()),
        tools: Vec::new(),
    }
}

/// 4b:帧定携带用户消息的 JSON 数组为一条 user 消息,前缀
/// `Generate the session title from this JSON array of human messages:\n...`。
fn frame_title_messages(first_text: &str) -> Value {
    let array = serde_json::to_string(&json!([{ "text": first_text }])).unwrap_or_default();
    let framed =
        format!("Generate the session title from this JSON array of human messages:\n{array}");
    json!([{ "role": "user", "content": [{ "type": "text", "text": framed }] }])
}

/// 4b:从流式事件提取标题文本 → normalize(maxTitleBytes=80,base 默认)。
///
/// 定稿优先:Responses/Anthropic 方言对纯文本流既发 `Chunk` 直播增量、
/// 又在流末发携带**定稿全文**的 `AssistantMessage`(二者内容重叠);
/// Chunk 仅累积、AssistantMessage 覆盖,取「定稿,否则累积」——与
/// engine 侧消费范式一致(engine.rs `final_message` 优先、chunks 回退),
/// 否则标题文本被拼两遍。
fn title_from_events(events: &[LlmEvent]) -> String {
    let mut streamed = String::new();
    let mut final_text: Option<&str> = None;
    for ev in events {
        match ev {
            LlmEvent::Chunk(delta) => streamed.push_str(delta),
            LlmEvent::AssistantMessage(m) => {
                if let Some(c) = m["content"].as_str() {
                    final_text = Some(c);
                }
            }
            _ => {}
        }
    }
    let text = final_text.unwrap_or(&streamed);
    crate::title::normalize_session_title(text, 80)
}

/// FTS 索引损坏家族的错误文案指纹(turso Corrupt 语义的稳定子串):
/// 覆盖旧版建库、外来毒行(registry/tombstone 扫描)、控制行缺失、
/// 行解码三态、chunk 序号异常与重复、段数据/identity 列缺失、段读取
/// 失败。升级 turso 后若新增损坏文案须同步扩列。
const FTS_CORRUPT_MARKERS: [&str; 13] = [
    "older version of Turso",
    "unrecognized row",
    "no control row",
    "no control record",
    "no record payload",
    "row path is not text",
    "row chunk number is not an integer",
    "row payload is not a blob",
    "malformed file ordinal",
    "duplicate FTS chunk",
    "has a registry row but no loaded data",
    "no document identity",
    "FTS segment reader",
];

/// 错误是否属于 FTS 索引损坏家族(检索全链路的任何阶段都可能炸:
/// 同步/清理/查询;turso 错误经文本包装后子串仍原样保留)
fn is_fts_corrupt(message: &str) -> bool {
    FTS_CORRUPT_MARKERS.iter().any(|m| message.contains(m))
}

/// job 生命周期事件 → 呈现行(latest-wins fold;基线合并与落档种子
/// 共用)。行 shape 与 shell_job_rows 对齐(桌面整体替换帧直接吃);
/// spawned 无后续 settled/lost = 开放行(running),lost 归 failed,
/// finishedAt 取补账事件时刻(重启发现 = 任务终止的事实边界,
/// 缺它桌面计时会按 now 差一直走表)
fn fold_job_rows(log: &Mutex<EventLog>) -> Vec<Value> {
    let events = log
        .lock_recover()
        .collect_of_types(&["job/spawned", "job/settled", "job/lost"]);
    let mut order: Vec<String> = Vec::new();
    let mut rows: HashMap<String, Value> = HashMap::new();
    for ev in events {
        let Some(job) = ev.data["jobId"].as_str().map(str::to_string) else {
            continue;
        };
        match ev.r#type.as_str() {
            "job/spawned" => {
                order.push(job.clone());
                rows.insert(
                    job,
                    json!({
                        "id": ev.data["jobId"],
                        "kind": "shell",
                        "label": ev.data["label"],
                        "status": "running",
                        "startedAt": ev.data["startedAt"],
                    }),
                );
            }
            "job/settled" => {
                if let Some(row) = rows.get_mut(&job) {
                    row["status"] = ev.data["status"].clone();
                    row["finishedAt"] = ev.data["finishedAt"].clone();
                }
            }
            "job/lost" => {
                if let Some(row) = rows.get_mut(&job) {
                    row["status"] = json!("failed");
                    // 丢失行必须在补账时刻定格:缺 finishedAt 时桌面计时
                    // 回落 now 差,死任务会一直走表
                    row["finishedAt"] = json!(ev.time);
                }
            }
            _ => {}
        }
    }
    order.into_iter().filter_map(|k| rows.remove(&k)).collect()
}

/// job/settled 信封(状态 + 落定时刻都取自帧行,不经注册表二次查)
fn job_settled_event(job_id: &str, row: &Value) -> EventEnvelope {
    EventEnvelope::new_ignorable(
        "job/settled",
        now_ms() as i64,
        json!({
            "jobId": job_id,
            "status": row["status"],
            "finishedAt": row["finishedAt"],
        }),
    )
}

impl AppHost {
    /// 构建宿主(fake = 假 provider,自检/测试)。装配失败即拒(fail-fast)
    pub fn new(workspace: PathBuf, fake: bool, api_key: &str) -> anyhow::Result<Self> {
        Self::new_at(workspace, fake, api_key, default_liuma_root())
    }

    /// 指定会话根构建(测试注入临时根,避免污染 ~/.liuma)
    pub fn new_at(
        workspace: PathBuf,
        fake: bool,
        api_key: &str,
        sessions_root: PathBuf,
    ) -> anyhow::Result<Self> {
        let workspace = sanitize_workspace_root(workspace);
        let workspace_clone = workspace.clone();
        // workspace 目录缺失时创建(否则后续建会话/写日志全部静默失败)
        std::fs::create_dir_all(&workspace_clone).map_err(|e| {
            anyhow::anyhow!("workspace 目录不可用 {}: {e}", workspace_clone.display())
        })?;
        let base = Resolved::resolve(
            liuma_app::ResolveArgs {
                workspace: Some(workspace_clone.display().to_string()),
                ..Default::default()
            },
            &workspace_clone.join("liuma.toml"),
        )?;
        let (mux, _) = broadcast::channel(512);
        let (host, _) = broadcast::channel(128);
        // 存量清洗:历史「流式增量+定稿全文双拼」bug 把 LLM 标题写成了
        // 翻倍文本(title_from_events 修复前生成);加载时平方串折叠还原
        let titles: HashMap<String, String> =
            std::fs::read_to_string(workspace_clone.join(TITLES_FILE))
                .ok()
                .and_then(|t| serde_json::from_str::<HashMap<String, String>>(&t).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|(k, v)| (k, crate::title::fold_doubled_title(&v)))
                .collect();
        // 设置先行:工作区注册表存于 settings.yaml
        let settings = SettingsStore::open(sessions_root.join("settings.yaml"));
        let reg_paths = settings.read().workspace_paths.clone();
        // 注册表顺序即显示顺序;缺席目录剔除,默认工作区保底在列。
        // 根目录不入册(sanitize 已回落,注册表残留项同样拦)
        let workspaces: Vec<PathBuf> = {
            let mut ws: Vec<PathBuf> = reg_paths
                .into_iter()
                .map(PathBuf::from)
                .filter(|p| p.is_dir() && p.parent().is_some())
                .collect();
            if !ws.contains(&workspace_clone) {
                ws.insert(0, workspace_clone.clone());
            }
            ws
        };
        // 迁移固化:从旧文件装载的清单回写 settings(一次性;此后旧文件
        // 不再被读——删除亦不影响)
        if settings.read().workspace_paths.is_empty() && workspaces.len() > 1 {
            let paths: Vec<String> = workspaces.iter().map(|p| p.display().to_string()).collect();
            let _ = settings.update(|s| s.workspace_paths = paths);
        }
        // 附件存储根与会话根同域(内容寻址对象,目录懒建)
        let attachments =
            liuma_attachment::AttachmentStore::new(sessions_root.join("attachments/v1"));
        let feedback = MessageFeedbackStore::new(sessions_root.join("feedback"));
        // MCP 连接任务后台 runtime:构造可能发生在无 tokio 上下文的线程
        // (桌面 GPUI 同步直调),此时自建专用 runtime 保活;已在 runtime
        // 内(CLI/测试)则复用当前 handle
        let (mcp_rt, mcp_rt_keepalive) = match tokio::runtime::Handle::try_current() {
            Ok(h) => (h, None),
            Err(_) => {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .map_err(|e| anyhow::anyhow!("MCP 后台 runtime 构建失败: {e}"))?;
                let h = rt.handle().clone();
                (h, Some(rt))
            }
        };
        std::fs::create_dir_all(&sessions_root).ok();
        let app = Self {
            workspace: workspace_clone,
            workspaces: std::sync::RwLock::new(workspaces),
            sessions_root,
            fake,
            api_key: api_key.to_string(),
            base,
            settings,
            provider_fp: Mutex::new(HashMap::new()),
            sessions: std::sync::RwLock::new(HashMap::new()),
            append_locks: AppendLocks::default(),
            live_children: Mutex::new(std::collections::HashSet::new()),
            jobs_sources: Mutex::new(HashMap::new()),
            shell_job_sources: Mutex::new(HashMap::new()),
            jobs: liuma_tools::JobsRegistry::new(),
            job_frame_seeds: Mutex::new(HashMap::new()),
            subagent_translators: Mutex::new(HashMap::new()),
            model_overrides: std::sync::RwLock::new(HashMap::new()),
            preset_overrides: std::sync::RwLock::new(HashMap::new()),
            effort_overrides: std::sync::RwLock::new(HashMap::new()),
            overrides_loaded: std::sync::RwLock::new(std::collections::HashSet::new()),
            titles: std::sync::RwLock::new(titles),
            list_cache: Mutex::new(HashMap::new()),
            title_gen_inflight: Mutex::new(std::collections::HashSet::new()),
            fake_title: Mutex::new(None),
            mux,
            host,
            pending: Mutex::new(HashMap::new()),
            mcp_status: Mutex::new(HashMap::new()),
            mcp_pool: liuma_mcp::McpPoolPort::new(),
            mcp_handles: Mutex::new(HashMap::new()),
            mcp_rt,
            skills: Arc::new(liuma_skill::SkillService::new()),
            mcp_rt_keepalive,
            fake_script: Mutex::new(Vec::new()),
            fake_extra_tools: Mutex::new(Vec::new()),
            models_cache: Mutex::new(HashMap::new()),
            search: tokio::sync::Mutex::new(None),
            attachments,
            feedback,
        };
        app.sweep_orphan_subagents();
        // 传输面指纹基线(此刻无附着会话,diff 出的「变更」无目标)
        app.sync_provider_transports();
        Ok(app)
    }

    /// 孤儿子代理清扫:origin=subagent 且父会话已不存在的会话整体移除
    /// (日志 + 目录 + 槽位)。父会话被删除时其子代理本应级联删除,
    /// 但历史删除(无级联时期)遗留下孤儿——侧栏隐藏它们,清单/检索/
    /// @ 候选却仍消费,呈现「无会话但有内容」的污染。启动时扫一遍,
    /// 自愈历史脏数据(运行中的删除由 delete_session 级联覆盖)
    fn sweep_orphan_subagents(&self) {
        let list = self.list_sessions();
        let live: std::collections::HashSet<&str> =
            list.iter().map(|s| s.session_id.as_str()).collect();
        let orphans: Vec<String> = list
            .iter()
            .filter(|s| {
                s.origin.as_deref() == Some("subagent")
                    && s.parent_session_id
                        .as_deref()
                        .is_none_or(|p| !live.contains(p))
            })
            .map(|s| s.session_id.clone())
            .collect();
        for id in orphans {
            // 运行态孤儿(理论不可达:父已死)失败无害,下次再扫
            let _ = self.delete_session(&id);
        }
    }

    /// provider 传输面热生效:指纹 diff 检测 api_key/base_url/dialect
    /// 变更(设置页保存与外部编辑 settings.yaml 共用一条路),变更
    /// provider 名下的**空闲**附着会话 detach——下次 prompt 以新凭据
    /// 重装配,当前对话即生效,无需新建/重启。运行中会话不动(不拦
    /// 正在跑的 turn;其后续 turn 间隙仍由本函数在下次变更时处理,
    /// 也可由用户停止后重发触发重装配)。返回变更 provider id 集
    pub fn sync_provider_transports(&self) -> Vec<String> {
        let current: ProviderFp = self
            .settings
            .read()
            .providers
            .iter()
            .map(|p| {
                (
                    p.id.clone(),
                    (p.api_key.clone(), p.base_url.clone(), p.dialect.clone()),
                )
            })
            .collect();
        let mut fp = self.provider_fp.lock_recover();
        let changed: Vec<String> = current
            .iter()
            .filter(|(id, v)| fp.get(id.as_str()) != Some(v))
            .map(|(id, _)| id.clone())
            .collect();
        if changed.is_empty() {
            return changed;
        }
        *fp = current;
        drop(fp);
        for pid in &changed {
            self.detach_idle_sessions_using(pid);
        }
        changed
    }

    /// 使用指定 provider 的空闲附着会话全部 detach(传输参数变更的
    /// 公共收口;会话 → 工作区 → 生效 provider 逐级解析)
    fn detach_idle_sessions_using(&self, provider_id: &str) {
        let ids: Vec<String> = self.sessions.read_recover().keys().cloned().collect();
        for id in ids {
            if self.session_provider(&id).id == provider_id
                && let Err(_e) = self.detach_if_idle(&id)
            {
                // 运行中:保持现装配,不拦正在跑的 turn
            }
        }
    }

    /// 探测 provider 模型清单:`GET {base}/models`。鉴权头按方言:
    /// anthropic = x-api-key + anthropic-version,openai 系 = Bearer。
    /// 失败(网络/鉴权/解析)→ 空 Vec——**不硬编码模型名**
    async fn fetch_provider_models(&self, provider: &ProviderEntry) -> Vec<String> {
        let key = self.resolve_provider_key(provider);
        Self::models_request(&provider.base_url, &provider.dialect, key).await
    }

    /// 裸模型发现(设置页「从端点获取」):显式 key 优先,缺席回退该
    /// provider 的四级凭据链;两者皆无 → 无鉴权头直试(部分网关免鉴权)
    pub async fn discover_models(
        &self,
        base_url: String,
        dialect: String,
        api_key: Option<String>,
        provider_id: Option<String>,
    ) -> Vec<String> {
        let key = match api_key {
            Some(k) => Some(k),
            None => provider_id.and_then(|pid| {
                let provider = self.settings.read().provider(Some(&pid));
                self.resolve_provider_key(&provider)
            }),
        };
        Self::models_request(&base_url, &dialect, key).await
    }

    /// GET `{base}/models` 并解析 `data[].id`;鉴权头按方言
    async fn models_request(base_url: &str, dialect: &str, key: Option<String>) -> Vec<String> {
        // 候选链:anthropic 面主路 {base}/v1/models;部分厂商(deepseek)
        // 不在 anthropic 面挂 models 端点,回落剥掉 /anthropic 后的
        // API 根(open.bigmodel.cn/api/anthropic 的 GLM 主路即命中)。
        // 候选按序试,首个非空清单胜出;全失败返回空(不缓存,可重探)。
        let mut candidates = vec![Self::models_url(base_url, dialect)];
        if dialect == "anthropic-messages"
            && let Some(root) = base_url.strip_suffix("/anthropic")
        {
            candidates.push(format!("{root}/v1/models"));
        }
        for url in &candidates {
            let models = Self::models_request_at(url.clone(), dialect, key.clone()).await;
            if !models.is_empty() {
                return models;
            }
        }
        Vec::new()
    }

    /// 单候选探测(URL 已定;models_request 的候选链终点)
    async fn models_request_at(url: String, dialect: &str, key: Option<String>) -> Vec<String> {
        let client = reqwest::Client::new();
        let mut req = client.get(&url);
        if let Some(key) = key {
            req = if dialect == "anthropic-messages" {
                req.header("x-api-key", &key)
                    .header("anthropic-version", "2023-06-01")
            } else {
                req.header("Authorization", format!("Bearer {key}"))
            };
        }
        match req.send().await {
            Ok(res) if res.status().is_success() => match res.json::<Value>().await {
                Ok(body) => body["data"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|m| m["id"].as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                Err(e) => {
                    warn!("[liuma-core] 模型探测解析失败: {e}");
                    vec![]
                }
            },
            Ok(res) => {
                warn!("[liuma-core] 模型探测 HTTP {}", res.status());
                vec![]
            }
            Err(e) => {
                warn!("[liuma-core] 模型探测请求失败: {e}");
                vec![]
            }
        }
    }

    /// 模型探测 URL(方言感知):anthropic-messages 面 = `{base}/v1/models`
    /// (Anthropic 规范路径;GLM anthropic 端点实测可用),OpenAI 系 =
    /// `{base}/models`。路径写死 `/models` 时 anthropic 面探测恒 404
    /// (bigmodel 回 200+`{"code":500,"msg":"404 NOT_FOUND"}` 形)。
    pub(crate) fn models_url(base_url: &str, dialect: &str) -> String {
        let tail = if dialect == "anthropic-messages" {
            "v1/models"
        } else {
            "models"
        };
        format!("{}/{}", base_url.trim_end_matches('/'), tail)
    }

    /// 确保模型清单就绪(describe 前调用):显式配置 > 探测缓存 > fake 演示 > 空。
    /// 真实模式探测失败保持缺席——UI 模型菜单为空,不做编造回退
    pub async fn ensure_models(&self) {
        if self.base.models.is_some() {
            return;
        }
        let provider = self.default_provider();
        if self.models_cache.lock_recover().contains_key(&provider.id) {
            return;
        }
        if self.fake {
            self.models_cache
                .lock_recover()
                .insert(provider.id.clone(), demo_models());
            return;
        }
        let fetched = self.fetch_provider_models(&provider).await;
        if !fetched.is_empty() {
            self.models_cache
                .lock_recover()
                .insert(provider.id.clone(), fetched);
        }
        // 失败:不缓存(下次 describe/手动刷新重试)
    }

    /// 手动刷新 provider 模型清单(设置页刷新入口;强制重探,
    /// 结果——含空——写入缓存,与 ensure_models 的「失败不缓存」区分)
    pub async fn refresh_models(&self, provider_id: &str) -> Vec<String> {
        let provider = self.settings.read().provider(Some(provider_id));
        let fetched = if self.fake && provider_id == self.default_provider().id {
            demo_models()
        } else {
            self.fetch_provider_models(&provider).await
        };
        self.models_cache
            .lock_recover()
            .insert(provider_id.to_string(), fetched.clone());
        fetched
    }

    /// provider 模型清单:**用户圈定清单**(设置页 models 字段)优先,
    /// 否则探测缓存;缺省 = 空。聊天模型选择器(describe.models)经此接上
    pub fn models_for(&self, provider_id: &str) -> Vec<String> {
        self.models_in(&self.settings.read(), provider_id)
    }

    /// [`Self::models_for`] 的快照内形态:已持设置快照的解析链
    /// ([`Self::route_for`])不再二次读设置
    fn models_in(&self, s: &SettingsFile, provider_id: &str) -> Vec<String> {
        let configured = s.provider(Some(provider_id)).models;
        if !configured.is_empty() {
            return configured;
        }
        self.models_cache
            .lock_recover()
            .get(provider_id)
            .cloned()
            .unwrap_or_default()
    }

    /// 拉取 provider 计费快照:GET 配置 URL(鉴权头按方言)→ JSON 路径
    /// 求值 → BillingSnapshot 写回 settings.billing_cache(落盘持久化)。
    /// 条目未显式配置时回落目录内置端点(内置计费默认显示);HTTP/解析/
    /// 路径全部未命中 → Err(错误串,设置页通告用)
    pub async fn fetch_billing(&self, provider_id: &str) -> Result<(), String> {
        let provider = self.settings.read().provider(Some(provider_id));
        let billing = match provider.billing.clone() {
            Some(b) => b,
            None => {
                match crate::settings::provider_catalog()
                    .into_iter()
                    .find(|e| e.id == provider_id)
                    .and_then(|e| e.billing)
                {
                    Some(b) => b,
                    None => return Err("该 provider 未配置计费端点".into()),
                }
            }
        };
        let Some(key) = self.resolve_provider_key(&provider) else {
            return Err("凭据各级缺席,无法查询计费".into());
        };
        let snapshot = Self::billing_request(&billing, &provider.dialect, &key).await?;
        self.set_billing_cache(provider_id, snapshot)
            .map_err(|e| e.message)
    }

    /// 计费试查(编辑器「立即刷新」用**表单当前值**,不读已保存配置、
    /// 不落缓存;key 显式优先回退凭据链)。只求值,返回快照
    pub async fn test_billing(
        &self,
        cfg: BillingConfig,
        dialect: String,
        api_key: Option<String>,
        provider_id: Option<String>,
    ) -> Result<BillingSnapshot, String> {
        let key = match api_key {
            Some(k) if !k.is_empty() => Some(k),
            _ => provider_id.and_then(|pid| {
                let provider = self.settings.read().provider(Some(&pid));
                self.resolve_provider_key(&provider)
            }),
        }
        .ok_or("凭据各级缺席,无法查询计费")?;
        Self::billing_request(&cfg, &dialect, &key).await
    }

    /// 计费缓存落盘(试查通过后由桌面侧显式写入)
    pub fn set_billing_cache(
        &self,
        provider_id: &str,
        snapshot: BillingSnapshot,
    ) -> Result<(), RpcError> {
        self.settings
            .update(|s| {
                if let Some(p) = s.providers.iter_mut().find(|p| p.id == provider_id) {
                    p.billing_cache = Some(snapshot.clone());
                }
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// GET 计费 URL → 按路径集求值 → 快照(纯请求,无副作用)
    async fn billing_request(
        cfg: &BillingConfig,
        dialect: &str,
        key: &str,
    ) -> Result<BillingSnapshot, String> {
        let client = reqwest::Client::new();
        let mut req = client.get(&cfg.url);
        req = if cfg.auth_style.as_deref() == Some("raw") {
            // 裸 token(GLM 用量端点形态):Authorization: <key> 原样
            req.header("Authorization", key)
        } else if dialect == "anthropic-messages" {
            req.header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
        } else {
            req.header("Authorization", format!("Bearer {key}"))
        };
        let res = req.send().await.map_err(|e| format!("请求失败:{e}"))?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        // 先按文本读(错误信息可携带响应片段,路径未命中时用户能看到
        // 端点实际返回了什么),再解析 JSON
        let text = res.text().await.map_err(|e| format!("读取失败:{e}"))?;
        let body: Value = serde_json::from_str(&text)
            .map_err(|e| format!("响应解析失败({e}):{}", Self::body_snippet(&text)))?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let snapshot = match cfg.kind {
            BillingKind::Balance => {
                let amount = cfg
                    .paths
                    .balance
                    .as_deref()
                    .and_then(|p| json_path(&body, p))
                    .and_then(|v| {
                        v.as_str()
                            .map(String::from)
                            .or_else(|| v.as_f64().map(|f| f.to_string()))
                    })
                    .ok_or("余额路径未命中")?;
                let currency = cfg
                    .paths
                    .currency
                    .as_deref()
                    .and_then(|p| json_path(&body, p))
                    .and_then(|v| v.as_str().map(String::from));
                BillingSnapshot::Balance {
                    fetched_at_ms: now_ms,
                    amount,
                    currency,
                }
            }
            BillingKind::Usage => {
                let pct = |p: &Option<String>| {
                    p.as_deref()
                        .and_then(|p| json_path(&body, p))
                        .and_then(json_percent)
                };
                // 重置时间:字符串原样;epoch 毫秒数字字符串化
                let reset_ts = |p: &Option<String>| {
                    p.as_deref()
                        .and_then(|p| json_path(&body, p))
                        .and_then(|v| {
                            v.as_str()
                                .map(String::from)
                                .or_else(|| v.as_f64().map(|f| f.to_string()))
                        })
                };
                BillingSnapshot::Usage {
                    fetched_at_ms: now_ms,
                    pct_5h: pct(&cfg.paths.usage_5h),
                    pct_7d: pct(&cfg.paths.usage_7d),
                    resets: reset_ts(&cfg.paths.resets),
                    resets_7d: reset_ts(&cfg.paths.resets_7d),
                }
            }
        };
        let has_data = match &snapshot {
            BillingSnapshot::Balance { amount, .. } => !amount.is_empty(),
            BillingSnapshot::Usage { pct_5h, pct_7d, .. } => pct_5h.is_some() || pct_7d.is_some(),
        };
        if !has_data {
            return Err(format!("路径未命中,响应:{}", Self::body_snippet(&text)));
        }
        Ok(snapshot)
    }

    /// 响应体诊断片段(去空白截 160 字;错误信息里展示端点实际返回)
    fn body_snippet(text: &str) -> String {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let cut: String = flat.chars().take(160).collect();
        if flat.chars().count() > 160 {
            format!("{cut}…")
        } else {
            cut
        }
    }

    /// provider 凭据解析(凭据链;显式注入 = 启动时传入的非空 key)
    fn resolve_provider_key(&self, provider: &ProviderEntry) -> Option<String> {
        let explicit = if self.api_key.is_empty() {
            None
        } else {
            Some(self.api_key.as_str())
        };
        resolve_credential(explicit, provider)
    }

    /// 会话所属工作区的生效 provider([`Self::route_for`] 的 provider 半边)
    fn provider_for(&self, ws: &Path) -> ProviderEntry {
        self.route_for(ws).provider
    }

    /// 默认工作区的生效路由(describe / 启动探测的锚点):provider 与
    /// model 恒为同一对
    pub fn default_route(&self) -> Route {
        self.route_for(&self.default_workspace())
    }

    /// 默认工作区 provider([`Self::default_route`] 的 provider 半边)
    fn default_provider(&self) -> ProviderEntry {
        self.default_route().provider
    }

    /// 工作区生效路由:provider 与 model **成对解析,两半同源**。
    ///
    /// 路由是一个值,不是两个各自回落的值。此前 provider 半边走
    /// 「工作区默认 > 内置 deepseek」,model 半边走「工作区默认 > 默认
    /// 工作区默认」,从没写过自己默认的工作区会被拼成
    /// `{内置 provider, 另一家的模型}`——选择器显示那家模型已选中,请求
    /// 却发往内置 provider,端点整轮 400(实测事故;同一类错配在遗留
    /// 覆盖、悬空引用上各打过一次补丁,病根在这里)。
    ///
    /// 解析序,每级都从同一处取 provider 与 model,整对成立才采用:
    /// 1. 本工作区默认([`Self::bound_route`]);
    /// 2. 默认工作区默认(同口径;默认工作区即全局默认的所在);
    /// 3. 内置回落:注册表 deepseek(缺席 = 合成条目)+ 装配默认模型。
    ///
    /// 工作区默认是「新会话的起点」而非某个会话的显式选择,陈旧值在
    /// 此自愈;会话路由事件不经过这里,准入语义(清单漂移不换轨)不变
    fn route_for(&self, ws: &Path) -> Route {
        let s = self.settings.read();
        if let Some(route) = self.bound_route(&s, &project_key(&ws.display().to_string())) {
            return route;
        }
        let default = self.default_workspace();
        if default != ws
            && let Some(route) = self.bound_route(&s, &project_key(&default.display().to_string()))
        {
            return route;
        }
        let provider = s.provider(None);
        let model = self.pick_model(&s, &provider, None);
        Route { provider, model }
    }

    /// 工作区默认 → 成对路由([`Self::route_for`] 第 1/2 级的单一口径)。
    /// 没有条目、或条目里 provider 与 model 都没写(只落了 preset /
    /// effort 等非路由默认)= None:这个工作区没有自己的路由,由调用方
    /// 顺延下一级;provider 写了却已不在册同样 = None——这对默认整体
    /// 失效,不拿它的 model 去配别家;只写 model 没写 provider = 内置
    /// provider 配该 model
    fn bound_route(&self, s: &SettingsFile, key: &str) -> Option<Route> {
        let d = s.workspaces.get(key)?;
        if d.provider.is_none() && d.model.is_none() {
            return None;
        }
        let provider = match d.provider.as_deref() {
            Some(pid) => s.providers.iter().find(|p| p.id == pid)?.clone(),
            None => s.provider(None),
        };
        let model = self.pick_model(s, &provider, d.model.clone());
        Some(Route { provider, model })
    }

    /// provider 下的默认模型:候选序 = 配置值 > provider `default_model` >
    /// 装配默认(`base.model`);清单在场时取第一个在清单内的,全不在 →
    /// 清单首项(陈旧的默认模型名不外发),清单缺席 = 无从校验,取首个候选
    fn pick_model(
        &self,
        s: &SettingsFile,
        provider: &ProviderEntry,
        configured: Option<String>,
    ) -> String {
        let list = self.models_in(s, &provider.id);
        configured
            .into_iter()
            .chain(provider.default_model.clone())
            .chain(Some(self.base.model.clone()))
            .find(|m| list.is_empty() || list.iter().any(|x| x == m))
            .or_else(|| list.first().cloned())
            .unwrap_or_default()
    }

    /// 工作区(按名;未知 = 默认工作区)的生效路由:hero 态(选中工作区
    /// 未开会话)的展示与写侧基准,与会话冷装配同取 [`Self::route_for`]
    pub fn workspace_route(&self, ws_name: &str) -> Route {
        let ws = self
            .workspace_of(ws_name)
            .unwrap_or_else(|| self.default_workspace());
        self.route_for(&ws)
    }

    /// 工作区名 → 路径(默认工作区名 = basename)
    fn workspace_of(&self, name: &str) -> Option<PathBuf> {
        self.workspaces
            .read_recover()
            .iter()
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == name)
            })
            .cloned()
    }

    /// 默认工作区 = 清单第 0 位(UI 侧 default_workspace 语义的唯一权威;
    /// 空表仅引导期出现,回落启动目录)
    pub fn default_workspace(&self) -> PathBuf {
        self.workspaces
            .read_recover()
            .first()
            .cloned()
            .unwrap_or_else(|| self.workspace.clone())
    }

    /// 默认工作区名(basename;list_sessions 默认区判定用)
    fn default_workspace_name(&self) -> String {
        self.default_workspace()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string()
    }

    /// 会话 id → (所在工作区, 文件 stem)。
    /// 非默认工作区会话 id = "<ws 名>/<stem>";默认工作区 = 裸 stem(兼容)
    fn resolve_session(&self, id: &str) -> (PathBuf, String) {
        if let Some((ws_name, stem)) = id.split_once('/')
            && let Some(ws) = self.workspace_of(ws_name)
        {
            return (ws, stem.to_string());
        }
        (self.default_workspace(), id.to_string())
    }

    /// 工作区名列表(默认在前)
    pub fn workspace_names(&self) -> Vec<String> {
        self.workspaces
            .read_recover()
            .iter()
            .filter_map(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(ToOwned::to_owned)
            })
            .collect()
    }

    /// 添加工作区:目录须存在、名称(= basename)不与现有冲突;持久化 + 广播
    pub fn add_workspace(&self, path: &str) -> Result<String, RpcError> {
        let p = PathBuf::from(path);
        if !p.is_dir() {
            return Err(RpcError::bad_request("目录不存在"));
        }
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| RpcError::bad_request("路径无名"))?
            .to_string();
        if self.workspace_of(&name).is_some() {
            return Err(RpcError::bad_request("同名工作区已存在"));
        }
        self.workspaces.write_recover().push(p);
        self.persist_workspaces()?;
        let _ = self.host.send(frame("host/workspace-changed", json!({})));
        Ok(name)
    }

    /// 工作区注册表落盘(settings.workspace_paths 与内存顺序同步)
    fn persist_workspaces(&self) -> Result<(), RpcError> {
        let paths: Vec<String> = self
            .workspaces
            .read_recover()
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        self.settings
            .update(|s| s.workspace_paths = paths)
            .map_err(|e| RpcError::internal(format!("工作区清单持久化失败:{e}")))
    }

    /// 工作区显示名(标题覆盖;缺席 = basename)。仅显示层,
    /// 身份与路由恒用 basename
    pub fn workspace_title(&self, name: &str) -> String {
        self.settings
            .read()
            .workspace_titles
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }

    /// 重命名工作区(= 设置显示标题;空/同名 = 清除覆盖回 basename)
    pub fn rename_workspace(&self, name: &str, title: &str) -> Result<(), RpcError> {
        self.workspace_of(name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        let title = title.trim().chars().take(60).collect::<String>();
        self.settings
            .update(|s| {
                if title.is_empty() || title == name {
                    s.workspace_titles.remove(name);
                } else {
                    s.workspace_titles.insert(name.to_string(), title);
                }
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        let _ = self.host.send(frame("host/workspace-changed", json!({})));
        Ok(())
    }

    /// 侧栏置顶清单(会话 + 工作区;写入序即展示序)
    pub fn pinned(&self) -> (Vec<String>, Vec<String>) {
        let s = self.settings.read();
        (s.pinned_sessions.clone(), s.pinned_workspaces.clone())
    }

    /// 置顶/取消置顶会话(id 已在列 = 取消)。写侧去重截断;存在性由
    /// 渲染侧过滤(置顶节只显清单内会话),host 不做注册表校验——
    /// 会话清单随工作区扫描漂移,严格校验会让「清掉日志后残留的
    /// 置顶项」永远无法手工移除
    pub fn toggle_pinned_session(&self, id: &str) -> Result<(), RpcError> {
        let id = id.trim().chars().take(200).collect::<String>();
        if id.is_empty() {
            return Err(RpcError::bad_request("会话 id 为空"));
        }
        self.settings
            .update(|s| {
                if let Some(pos) = s.pinned_sessions.iter().position(|v| v == &id) {
                    s.pinned_sessions.remove(pos);
                } else {
                    s.pinned_sessions.insert(0, id.clone());
                    s.pinned_sessions.truncate(32);
                }
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        Ok(())
    }

    /// 置顶/取消置顶工作区(同上;工作区须在注册表)
    pub fn toggle_pinned_workspace(&self, name: &str) -> Result<(), RpcError> {
        self.workspace_of(name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        self.settings
            .update(|s| {
                if let Some(pos) = s.pinned_workspaces.iter().position(|v| v == name) {
                    s.pinned_workspaces.remove(pos);
                } else {
                    s.pinned_workspaces.insert(0, name.to_string());
                    s.pinned_workspaces.truncate(32);
                }
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        Ok(())
    }

    /// 会话手动排序(侧栏单列表拖拽产物;写入序即展示序)
    pub fn session_order(&self) -> Vec<String> {
        self.settings.read().session_order.clone()
    }

    /// 全量覆写会话手动排序(trim/去空/保序去重,不截断——清单可超
    /// 置顶的 32 量级)。不校验存在性:清单随工作区扫描漂移,缺席 id
    /// 由渲染侧剪除;不广播帧(桌面拖拽本地即应用,同 toggle_pinned
    /// 落盘不 send 口径)
    pub fn set_session_order(&self, ids: Vec<String>) -> Result<(), RpcError> {
        let mut seen = std::collections::HashSet::new();
        let ids: Vec<String> = ids
            .into_iter()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty() && seen.insert(id.clone()))
            .collect();
        self.settings
            .update(|s| s.session_order = ids)
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        Ok(())
    }

    /// 移除工作区(仅出清单;默认工作区不可移除)。该工作区的附着会话
    /// 随之卸载(槽移除,文件保留——重新添加即恢复);标题覆盖清理
    pub fn remove_workspace(&self, name: &str) -> Result<(), RpcError> {
        let ws = self
            .workspace_of(name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        if ws == self.default_workspace() {
            return Err(RpcError::bad_request("默认工作区不可移除"));
        }
        // 卸载该工作区的附着会话(锁序:sessions → workspaces,与既有写序一致)
        let victims: Vec<String> = self
            .sessions
            .read_recover()
            .keys()
            .filter(|id| self.resolve_session(id).0 == ws)
            .cloned()
            .collect();
        if !victims.is_empty() {
            let mut slots = self.sessions.write_recover();
            for id in &victims {
                slots.remove(id);
            }
        }
        self.workspaces.write_recover().retain(|p| *p != ws);
        self.persist_workspaces()?;
        self.settings
            .update(|s| {
                s.workspace_titles.remove(name);
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        let _ = self.host.send(frame("host/workspace-changed", json!({})));
        Ok(())
    }

    /// 工作区排序(移到 `before` 之前;
    /// before 缺席/未知 = 移到末尾)
    pub fn reorder_workspace(&self, name: &str, before: Option<&str>) -> Result<(), RpcError> {
        let ws = self
            .workspace_of(name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        let before_ws = match before {
            Some(b) => Some(
                self.workspace_of(b)
                    .ok_or_else(|| RpcError::bad_request("未知工作区(锚点)"))?,
            ),
            None => None,
        };
        let mut list = self.workspaces.write_recover();
        list.retain(|p| *p != ws);
        let at = match &before_ws {
            Some(b) => list.iter().position(|p| p == b).unwrap_or(list.len()),
            None => list.len(),
        };
        list.insert(at, ws);
        drop(list);
        self.persist_workspaces()?;
        let _ = self.host.send(frame("host/workspace-changed", json!({})));
        Ok(())
    }

    /// 系统目录选择:macOS `osascript choose folder` 弹原生对话框,
    /// 返回 POSIX 绝对路径(模态阻塞,须在 spawn_blocking 中调用)。
    /// 取消/不可用 → bad_request。
    pub fn pick_workspace_directory(&self) -> Result<String, RpcError> {
        #[cfg(target_os = "macos")]
        {
            use std::process::Command;
            let out = Command::new("osascript")
                .args([
                    "-e",
                    "POSIX path of (choose folder with prompt \"选择工作区目录\")",
                ])
                .output()
                .map_err(|e| RpcError::internal(format!("无法启动系统对话框:{e}")))?;
            if !out.status.success() {
                return Err(RpcError::bad_request("用户取消或系统对话框不可用"));
            }
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if path.is_empty() {
                return Err(RpcError::bad_request("用户取消"));
            }
            Ok(path)
        }
        // Windows:PowerShell + WinForms FolderBrowserDialog(与 osascript
        // 同形——起外部进程、stdout 拿路径、模态阻塞)。TopMost 透明窗体作
        // owner:对话框不从属于本进程窗口,无 owner 时可能被压在后面,用户
        // 看到的正是「点了没反应」。-STA:COM 对话框的线程模型要求。
        // FolderBrowserDialog 是老式树形选择;现代 IFileDialog 需进程内
        // COM,留作后续(缝不变,只换实现)。
        #[cfg(target_os = "windows")]
        {
            use std::process::{Command, Stdio};
            let program = liuma_sandbox::shell::shell_program()
                .ok_or_else(|| RpcError::internal("未找到可用的 PowerShell"))?
                .display()
                .to_string();
            let (_, mut args) = liuma_sandbox::shell::command_argv(
                liuma_sandbox::shell::dialect(),
                std::path::Path::new(&program),
                r#"
Add-Type -AssemblyName System.Windows.Forms | Out-Null
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = '选择工作区目录'
$dialog.ShowNewFolderButton = $true
if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.Write($dialog.SelectedPath)
} else {
    exit 1
}
"#,
            );
            // COM 目录对话框要求 STA(v5.1 控制台虽默认 STA,显式声明不依赖默认)
            args.insert(0, "-STA".into());
            let out = Command::new(&program)
                .args(&args)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| RpcError::internal(format!("无法启动系统对话框:{e}")))?;
            if !out.status.success() {
                return Err(RpcError::bad_request("用户取消或系统对话框不可用"));
            }
            // 输出编码由 command_argv 的前导固定为 UTF-8(本进程不在受限
            // 令牌下,前导不会被语言模式挡掉)
            let path = liuma_sandbox::text::decode_output(&out.stdout)
                .trim()
                .trim_matches('"')
                .to_string();
            if path.is_empty() {
                return Err(RpcError::bad_request("用户取消"));
            }
            Ok(path)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = self;
            Err(RpcError::internal("系统目录选择暂仅支持 macOS 与 Windows"))
        }
    }

    /// 会话日志快照(附着 = 活日志克隆;冷会话 = 文件重放)
    fn session_log(&self, id: &str) -> Result<Vec<EventEnvelope>, RpcError> {
        if let Some(slot) = self.get_slot(id)
            && let Some(inner) = slot.inner.get()
        {
            // 恢复式取锁:中毒也取回原值(此前 map_err 让读取以
            // 「log 锁中毒」失败)
            let l = inner.log.lock_recover();
            Ok(l.iter().collect())
        } else {
            let path = self.slot_path(id);
            if !path.exists() {
                return Err(RpcError::session_not_found(id));
            }
            Ok(liuma_app::load_log(&path.display().to_string())
                .map_err(|e| RpcError::internal(format!("日志重载失败:{e}")))?
                .iter()
                .collect())
        }
    }

    /// 会话日志锁内借用执行 f(附着 = 活日志借用;冷会话 = 读取端口
    /// 一次载入后重挂 EventLog)。fold 型消费方(stats/锚点/轨迹/
    /// 事件读)走 [`EventLog::for_each`] 借用折叠或 `get` O(1) 定位,
    /// 不整表物化——owned 展开在长会话下是数百 MB 级瞬时分配。
    /// 临界区内无 await(std::sync::Mutex);代价是运行中会话 fold
    /// 期间短暂阻塞 append(纯计数 fold 毫秒级)。
    /// 冷路径经 [`liuma_session::EventStore`] 读取端口(JSONL 实现;
    /// 未来索引实现替换点)。Err = 会话不存在/日志不可读。
    fn with_session_log<T>(
        &self,
        id: &str,
        f: impl FnOnce(&EventLog) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        if let Some(slot) = self.get_slot(id)
            && let Some(inner) = slot.inner.get()
        {
            let l = inner.log.lock_recover();
            return f(&l);
        }
        let path = self.slot_path(id);
        if !path.exists() {
            return Err(RpcError::session_not_found(id));
        }
        // 冷路径直读(load_log 流式解码 + 打包表示,行盲):**不得**走
        // EventStore::all() 的全量 Vec——46 万事件会话 = ~379MB 瞬时展开,
        // 且 open_session 的 stats/history 并发竞速里谁先触发冷路径就吃
        // 这一份高水位(实测同会话 209MB↔461MB 抖动的根因)
        let log = liuma_app::load_log(&path.display().to_string())
            .map_err(|e| RpcError::internal(format!("日志重载失败:{e}")))?;
        f(&log)
    }

    /// session.trajectory:轨迹台账(记录尾窗 + 全量请求清单)。
    /// 分页按记录 index:before_index 给定时返回更早一窗(「加载更早」)。
    pub fn session_trajectory(
        &self,
        id: &str,
        max_records: usize,
        before_index: Option<u64>,
    ) -> Result<Value, RpcError> {
        let page = self.trajectory_page(id, max_records, before_index)?;
        Ok(serde_json::to_value(page).unwrap_or(Value::Null))
    }

    /// 轨迹台账 typed 出口(桌面进程内直调;RPC 层走 [`Self::session_trajectory`]
    /// 的 JSON 序列化)。max_records clamp 1..2000,before_index = 尾窗向前分页。
    /// 热会话读驻留折叠器快照(免全量重折叠;读前兜底补喂,漏喂自愈),
    /// 冷会话原样全量折叠
    pub fn trajectory_page(
        &self,
        id: &str,
        max_records: usize,
        before_index: Option<u64>,
    ) -> Result<crate::trajectory::TrajectoryPage, RpcError> {
        if let Some(slot) = self.get_slot(id)
            && let Some(inner) = slot.inner.get()
        {
            sync_trajectory_from_log(id, &inner.log, &inner.traj, &self.mux);
            let mut page = inner
                .traj
                .lock_recover()
                .snapshot(max_records, before_index);
            for req in &mut page.requests {
                if req.provider.is_empty() {
                    req.provider = self.base.dialect.clone();
                }
            }
            return Ok(page);
        }
        let page = self.with_session_log(id, |log| {
            // 流式折叠(for_each 借用,免整表物化)
            let mut folder = crate::trajectory::TrajectoryFolder::new();
            log.for_each(|ev| {
                folder.feed(ev);
            });
            Ok(crate::trajectory::page_of(
                folder.data(),
                max_records,
                before_index,
            ))
        })?;
        Ok(page)
    }

    /// session.stats:轮/步/LLM 与工具时长/首 token/速率/缓存/tokens/上下文占用,
    /// 另带 turnList(全部完成轮桶,桌面按轮号喂历史轮尾用量)。
    /// 全量 fold 与直播推送([`stats::StatsAgg`])共用同一 apply 逻辑;
    /// 冷读(打开会话/丢帧自愈)走此路径,直播增量见 driver_loop。
    /// 锁内借用 fold,不克隆日志快照(原 session_log 路径深克隆全档)。
    pub fn session_stats(&self, id: &str) -> Result<Value, RpcError> {
        let provider_label = self.session_provider(id).id.clone();
        let ctx_window = self.session_context_window(id);
        self.with_session_log(id, |log| {
            let mut agg = stats::StatsAgg::with_retained_turns();
            let mut bd = crate::context::BreakdownAcc::default();
            log.for_each(|ev| {
                agg.apply(&ev.r#type, ev.time, &ev.data);
                bd.push(ev);
            });
            let b = bd.snapshot();
            Ok(agg.to_json_full(
                stats::Breakdown {
                    system_tokens: b.system_tokens,
                    tools_tokens: b.tools_tokens,
                    message_tokens: b.message_tokens,
                },
                ctx_window,
                &provider_label,
            ))
        })
    }

    /// 工作区 liuma.toml 显式配置(合并序中设置层的上位;读失败视为无)
    fn ws_config(&self, ws: &Path) -> liuma_host::LiumaConfig {
        liuma_host::LiumaConfig::load(&ws.join("liuma.toml")).unwrap_or_default()
    }

    /// 默认模型 = 默认工作区生效路由的 model 半边(与
    /// [`Self::default_provider`] 恒为同一对;解析口径见
    /// [`Self::route_for`])
    pub fn default_model(&self) -> String {
        self.default_route().model
    }

    /// 会话当前模型(会话覆盖 > 工作区 liuma.toml > 设置工作区默认 > 默认模型)
    /// 会话路由事件 fold(最后一条 `route/selection`;驻留日志优先/
    /// 冷读盘)。None = 无选择(回落工作区默认)
    fn session_route(&self, id: &str) -> Option<(String, String)> {
        with_session_events(self, id, |log| {
            log.last_matching("route/selection", |_| true)
                .and_then(|ev| {
                    Some((
                        ev.data["provider"].as_str()?.to_string(),
                        ev.data["model"].as_str()?.to_string(),
                    ))
                })
        })
        .flatten()
    }

    /// 会话生效路由(provider + model 成对):装配、选择器与
    /// `turn/start.route` 同取这一对,[`Self::session_provider`] /
    /// [`Self::session_model`] 是它的两个半边。
    ///
    /// 合并序:会话路由事件 > 遗留侧车 model 覆盖 > 工作区 liuma.toml
    /// 钉选 > 工作区默认路由([`Self::route_for`])。后三级只覆盖 model,
    /// provider 恒为工作区默认路由的那一个。
    ///
    /// 路由事件命中且 provider 在册:原样采用(准入不改写:已存选择照常
    /// 执行,清单漂移不换轨,错误明面呈现)。provider 已不在册 = 该选择
    /// 无处可去,**整对**回落工作区默认路由(事件不改写:provider 日后
    /// 同 id 重新入册,选择自行恢复)——此前只回落 provider 半边、model
    /// 仍取事件,等于把被移除那家的模型名发给别家端点
    pub fn resolve_route(&self, id: &str) -> Route {
        let (ws_root, _) = self.resolve_session(id);
        if let Some((pid, model)) = self.session_route(id) {
            if let Some(provider) = self
                .settings
                .read()
                .providers
                .into_iter()
                .find(|p| p.id == pid)
            {
                return Route { provider, model };
            }
            warn!(
                "[liuma-core] session {id} 路由 provider {pid} 已不在注册表,整对回落工作区默认路由"
            );
        }
        let fallback = self.route_for(&ws_root);
        self.load_session_overrides(id);
        // 遗留侧车 model 覆盖回落:旧不对称语义的产物(无配对 provider),
        // 按工作区默认路由的 provider 清单判一次,不合法弃用(迁移行为,
        // 非运行时守卫;新写入经 set_route 永远成对且不落侧车)
        if let Some(m) = self.model_overrides.read_recover().get(id).cloned() {
            let list = self.models_for(&fallback.provider.id);
            if list.is_empty() || list.iter().any(|x| x == &m) {
                return Route {
                    provider: fallback.provider,
                    model: m,
                };
            }
            warn!("[liuma-core] session {id} 遗留覆盖模型 {m} 不在当前 provider 清单,弃用(迁移)");
        }
        if let Some(m) = self.ws_config(&ws_root).model {
            return Route {
                provider: fallback.provider,
                model: m,
            }; // liuma.toml 显式钉选:文件级意图
        }
        fallback
    }

    /// 会话生效 provider([`Self::resolve_route`] 的 provider 半边)
    pub fn session_provider(&self, id: &str) -> ProviderEntry {
        self.resolve_route(id).provider
    }

    /// 会话生效模型([`Self::resolve_route`] 的 model 半边)
    pub fn session_model(&self, id: &str) -> String {
        self.resolve_route(id).model
    }

    /// 会话当前访问模式(fold 会话日志最后一个 sandbox/mode;无则默认
    /// workspace-write)。可重放:驻留日志优先,冷会话读盘,跨重启/子代理一致。
    pub fn session_permission(&self, id: &str) -> String {
        self.session_sandbox_mode(id).to_string()
    }

    /// 会话当前模型的上下文窗口(合并序:liuma.toml `context_window` >
    /// provider `model_context_windows[model]` > 内置默认 1M)。
    /// 消费方:引擎自动折叠阈值/保留尾、stats/context meter——同源不漂移。
    pub fn session_context_window(&self, id: &str) -> u64 {
        let (ws_root, _) = self.resolve_session(id);
        if let Some(w) = self.ws_config(&ws_root).context_window.filter(|w| *w > 0) {
            return w;
        }
        let route = self.resolve_route(id);
        route
            .provider
            .context_window_for(&route.model)
            .unwrap_or(liuma_compaction::DEFAULT_CONTEXT_WINDOW)
    }

    /// 会话当前 sandbox 模式(fold 会话日志,驻留优先/冷读盘;无则默认
    /// workspace-write)。原实现每次整读整解析磁盘 JSONL——桌面切换会话
    /// 时它跑在 GPUI 主线程,大会话是秒级冻结的来源之一。
    fn session_sandbox_mode(&self, id: &str) -> &'static str {
        with_session_events(self, id, crate::permission::sandbox_mode_of_log)
            .unwrap_or(crate::permission::DEFAULT_SANDBOX_MODE)
    }

    /// 会话当前审批策略(fold 会话日志,驻留优先/冷读盘;无则默认 ask)。
    pub fn session_approval(&self, id: &str) -> String {
        with_session_events(self, id, crate::permission::approval_policy_of_log)
            .map(str::to_string)
            .unwrap_or_else(|| crate::permission::DEFAULT_APPROVAL_POLICY.to_string())
    }

    /// 会话当前 preset(覆盖 > 工作区 liuma.toml > 设置工作区默认 > standard)
    pub fn session_preset(&self, id: &str) -> String {
        self.load_session_overrides(id);
        if let Some(p) = self.preset_overrides.read_recover().get(id) {
            return p.clone();
        }
        let (ws_root, _) = self.resolve_session(id);
        if let Some(p) = self.ws_config(&ws_root).preset {
            return p;
        }
        let key = project_key(&ws_root.display().to_string());
        if let Some(p) = self.settings.read().workspace(&key).preset {
            return p;
        }
        "standard".into()
    }

    /// 可选模型清单(describe 模型菜单;当前 provider 视角)
    /// 模型清单:显式配置 > 探测缓存 > fake 演示 > 空(不硬编码)
    pub fn models(&self) -> Vec<String> {
        if let Some(cfg) = &self.base.models {
            return cfg.clone();
        }
        self.models_for(&self.default_provider().id)
    }

    /// 推理等级清单(DeepSeek V4 thinking.reasoning_effort 取值)
    pub fn efforts(&self) -> Vec<String> {
        vec!["low".into(), "high".into(), "max".into()]
    }

    /// 会话当前推理等级(覆盖 > 工作区 liuma.toml > 设置工作区默认 > 装配默认;
    /// 兜底 High:思考输出需 thinking 参数)
    pub fn session_effort(&self, id: &str) -> Option<String> {
        self.load_session_overrides(id);
        if let Some(e) = self.effort_overrides.read_recover().get(id) {
            return Some(e.clone());
        }
        let (ws_root, _) = self.resolve_session(id);
        if let Some(e) = self.ws_config(&ws_root).reasoning_effort {
            return Some(e);
        }
        let key = project_key(&ws_root.display().to_string());
        if let Some(e) = self.settings.read().workspace(&key).effort {
            return Some(e);
        }
        self.base
            .reasoning_effort
            .clone()
            .or_else(|| Some("high".into()))
    }

    /// 切换推理等级(同 set-model 语义:空闲时重装配 + 工作区默认落盘)
    pub fn set_effort(&self, id: &str, effort: &str) -> Result<(), RpcError> {
        if !self.efforts().iter().any(|e| e == effort) {
            return Err(RpcError::bad_request("未知推理等级"));
        }
        self.detach_if_idle(id)?;
        self.load_session_overrides(id);
        self.effort_overrides
            .write_recover()
            .insert(id.into(), effort.into());
        self.persist_session_override(id, "effort", effort)
    }

    /// 权限预设清单(sandbox+approval 捆绑)。
    /// 每个预设的 sandbox 模式经 `sandbox/mode` 事件、approval 经
    /// `approval/policy` 事件落档,可重放。
    pub fn permissions(&self) -> Vec<String> {
        crate::permission::PRESETS
            .iter()
            .map(|p| p.name.to_string())
            .collect()
    }

    /// 权限预设选项(含名称描述,供前端 select)
    pub fn permission_options(&self) -> Vec<Value> {
        crate::permission::PRESETS
            .iter()
            .map(|p| {
                json!({
                    "value": p.name,
                    "name": p.name,
                    "sandbox": p.sandbox,
                    "approval": p.approval,
                })
            })
            .collect()
    }

    /// 默认权限预设名(新会话/缺 knob 时 pin;设置通用区权限行)。
    /// 读设置工作区默认 `default_permission_preset`;未设则按默认 knob 推导
    /// (workspace-write)。
    pub fn default_permission(&self) -> String {
        let key = project_key(&self.default_workspace().display().to_string());
        self.settings
            .read()
            .workspace(&key)
            .default_permission_preset
            .clone()
            .unwrap_or_else(|| {
                crate::permission::derive_preset(&crate::permission::KnobState::default())
            })
    }

    /// 设置默认权限预设(落盘为默认工作区默认;新会话 pin 时沿用)。
    /// defaultPreset——捆绑 sandbox+approval 的可选权限预设。
    pub fn set_default_permission_preset(&self, preset: &str) -> Result<(), RpcError> {
        if !crate::permission::PRESETS.iter().any(|p| p.name == preset) {
            return Err(RpcError::bad_request("未知权限预设"));
        }
        let key = project_key(&self.default_workspace().display().to_string());
        self.settings
            .update(|s| {
                s.workspaces
                    .entry(key)
                    .or_default()
                    .default_permission_preset = Some(preset.to_string())
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// preset 清单(内置 + workspace presets/ 目录;**与内置重名的工作区文件跳过**,
    /// 避免 standard/minimal 重复列出)。元数据真解析(单一来源 = manifest):
    /// 内置走同一加载路径;工作区坏文件以 broken 描述留在清单上
    /// (broken-preset 仍留 roster),不再恒显占位文案
    pub fn presets(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let ws = self.default_workspace();
        for id in ["standard", "minimal"] {
            let Ok(m) = liuma_host::PresetManifest::load(&ws, id) else {
                continue; // 内置解析失败 = 宿主 bug(编译期测试锁);不列死角
            };
            seen.insert(id.to_string());
            out.push(json!({
                "id": id,
                "name": m.metadata.display_name.as_deref().unwrap_or(id),
                "description": m.metadata.description,
            }));
        }
        if let Ok(entries) = std::fs::read_dir(ws.join("presets")) {
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().is_none_or(|x| x != "yaml") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !seen.insert(stem.to_string()) {
                    continue; // 与内置重名:跳过
                }
                match liuma_host::PresetManifest::load(&ws, stem) {
                    Ok(m) => out.push(json!({
                        "id": stem,
                        "name": m.metadata.display_name.as_deref().unwrap_or(stem),
                        "description": m.metadata.description,
                    })),
                    Err(err) => out.push(json!({
                        "id": stem,
                        "name": stem,
                        "description": format!("(不可用){err}"),
                    })),
                }
            }
        }
        out
    }

    /// 空闲时 detach(覆盖类切换的公共前置:下次 prompt 以新参数重装配)
    fn detach_if_idle(&self, id: &str) -> Result<(), RpcError> {
        let slots = self.sessions.read_recover();
        if let Some(slot) = slots.get(id) {
            if slot.running.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(RpcError::bad_request("会话运行中,请先停止"));
            }
            drop(slots);
            // 封「旧泵双写」窗口:pump/driver 任务持有旧 inner Arc 不退
            // 出,detach 前被取走的 queue_tx 仍可投递 Job → 旧泵以冻结
            // 高水位的旧 log 追加(重挂后与新日志双写)。置 closed 后
            // 旧任务对后续 Job/命令一律弃处理
            if let Some(slot) = self.sessions.read_recover().get(id)
                && let Some(inner) = slot.inner.get()
            {
                inner
                    .closed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.sessions.write_recover().remove(id);
        }
        Ok(())
    }

    /// 切换会话路由(provider + model 成对)。
    /// 校验:provider 注册在案 + model 在该 provider 清单(不过 =
    /// bad-request「路由不可用」)。通过:落
    /// `route/selection` 事件(意图层)+ 注入引擎事实层(下回合
    /// turn/start.route + 通告对比目标)+ 顺带写工作区默认(默认
    /// 跟随:新会话从新路由起步,已存路由的会话不受
    /// 影响)+ detach 空闲会话(驻留装配的传输面还是旧 provider 的,
    /// 下次 prompt 重装配;运行中拒绝)
    pub async fn set_route(
        self: &Arc<Self>,
        id: &str,
        provider_id: &str,
        model: &str,
    ) -> Result<(), RpcError> {
        let known = self
            .settings
            .read()
            .providers
            .iter()
            .any(|p| p.id == provider_id);
        if !known {
            return Err(RpcError::bad_request("未知 provider"));
        }
        if !self.models_for(provider_id).iter().any(|m| m == model) {
            return Err(RpcError::bad_request(format!(
                "模型 {model} 不在 provider {provider_id} 清单"
            )));
        }
        // 运行中拒绝(先于任何写侧:默认跟随与事件落档都不得发生在拒绝
        // 之后;空闲附着会话就地 detach)
        self.detach_if_idle(id)?;
        let (ws_root, _) = self.resolve_session(id);
        let key = project_key(&ws_root.display().to_string());
        self.settings
            .update(|s| {
                let d = s.workspaces.entry(key).or_default();
                d.provider = Some(provider_id.to_string());
                d.model = Some(model.to_string());
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        let slot = self.attach(id)?;
        let inner = slot.inner()?;
        let (tx, rx) = oneshot::channel();
        inner
            .queue_tx
            .send(Job::SetRoute {
                provider: provider_id.to_string(),
                model: model.to_string(),
                reply: tx,
            })
            .map_err(|_| RpcError::internal("session worker 已退出"))?;
        rx.await
            .map_err(|_| RpcError::internal("session worker 已退出"))??;
        // 落档后再度 detach:驻留装配的传输面(base_url/dialect/凭据)
        // 还是旧 provider 的,下次 prompt 重装配
        self.detach_if_idle(id)
    }

    /// 切换会话模型(单拨;路由三元组的 model 域):路由保持,仅换
    /// model——校验基准 = 会话当前 provider(路由事件命中其清单)。
    /// 运行中拒绝,语义同 [`Self::set_route`]
    pub async fn set_model(self: &Arc<Self>, id: &str, model: &str) -> Result<(), RpcError> {
        let provider = self.session_provider(id);
        self.set_route(id, &provider.id, model).await
    }

    /// 切换访问模式(经驱动通道落档 sandbox/mode;工具执行时动态 fold
    /// 同一日志——落档即对下一次执行生效,空闲与运行中一致)。
    /// setSandboxMode——写日志事件而非 override+settings,可重放。
    pub async fn set_permission(
        self: &Arc<Self>,
        id: &str,
        permission: &str,
    ) -> Result<(), RpcError> {
        if !crate::permission::SANDBOX_MODES.contains(&permission) {
            return Err(RpcError::bad_request("未知访问模式"));
        }
        let slot = self.attach(id)?;
        let inner = slot.inner()?;
        inner
            .queue_tx
            .send(Job::SetPermission(permission.into()))
            .map_err(|_| RpcError::internal("session worker 已退出"))?;
        Ok(())
    }

    /// 切换审批策略(经驱动通道落档 approval/policy;setApprovalPolicy 语义;
    /// 同 set_permission:落档即生效,运行中不拒)
    pub async fn set_approval(self: &Arc<Self>, id: &str, policy: &str) -> Result<(), RpcError> {
        if !crate::permission::APPROVAL_POLICIES.contains(&policy) {
            return Err(RpcError::bad_request("未知审批策略"));
        }
        let slot = self.attach(id)?;
        let inner = slot.inner()?;
        inner
            .queue_tx
            .send(Job::SetApproval(policy.into()))
            .map_err(|_| RpcError::internal("session worker 已退出"))?;
        Ok(())
    }

    /// 切换 preset(同 set-model 语义:空闲时重装配 + 工作区默认落盘)
    pub fn set_preset(&self, id: &str, preset: &str) -> Result<(), RpcError> {
        let known = self.presets().iter().any(|p| p["id"] == preset);
        if !known {
            return Err(RpcError::bad_request("未知 preset"));
        }
        self.detach_if_idle(id)?;
        self.load_session_overrides(id);
        self.preset_overrides
            .write_recover()
            .insert(id.into(), preset.into());
        self.persist_session_override(id, "preset", preset)
    }

    /// 会话级配置覆盖 sidecar(`<工作区>/.liuma/overrides.json`,
    /// 读侧懒并入内存映射)。工作区默认(settings)是**新会话的出厂
    /// 值**:单会话切换只写本会话的覆盖,不得顺带改写出厂值——否则
    /// 没有显式覆盖的会话全部跟随漂移。文件读写同 titles 的原子
    /// 顶替纪律(tmp + rename;半截 JSON = 整表丢弃回默认)
    const OVERRIDES_FILE: &str = ".liuma/overrides.json";

    /// 把该会话所属工作区的 sidecar 并入内存覆盖映射(每工作区进程
    /// 内一次;内存映射是唯一读面)
    fn load_session_overrides(&self, id: &str) {
        let (ws_root, _) = self.resolve_session(id);
        let key = project_key(&ws_root.display().to_string());
        if !self.overrides_loaded.write_recover().insert(key) {
            return;
        }
        let Ok(text) = std::fs::read_to_string(ws_root.join(Self::OVERRIDES_FILE)) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let merge = |dst: &std::sync::RwLock<HashMap<String, String>>, field: &str| {
            if let Some(map) = v[field].as_object() {
                let mut w = dst.write_recover();
                for (sid, val) in map {
                    if let Some(s) = val.as_str() {
                        w.insert(sid.clone(), s.to_string());
                    }
                }
            }
        };
        merge(&self.effort_overrides, "effort");
        merge(&self.model_overrides, "model");
        merge(&self.preset_overrides, "preset");
    }

    /// 单会话覆盖落盘(读改写 sidecar 的一个字段;其余字段原样保留)
    fn persist_session_override(&self, id: &str, field: &str, value: &str) -> Result<(), RpcError> {
        let (ws_root, _) = self.resolve_session(id);
        let path = ws_root.join(Self::OVERRIDES_FILE);
        let mut root = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        if !root.is_object() {
            root = serde_json::json!({});
        }
        root[field][id] = serde_json::json!(value);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        }
        let tmp = ws_root.join(format!("{}.tmp", Self::OVERRIDES_FILE));
        std::fs::write(&tmp, serde_json::to_string(&root).unwrap_or_default())
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        std::fs::rename(&tmp, &path)
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        Ok(())
    }

    /// 设置快照(设置页数据源):onboarding/provider 注册表/工作区
    /// 默认 + 各 provider 凭据可解析态(**不含明文**)
    pub fn settings_view(&self) -> Value {
        let file = self.settings.read();
        let providers: Vec<Value> = file
            .providers
            .iter()
            .map(|p| {
                let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
                // 明文不出视图:api_key 以「已设置」布尔呈现
                let key_set = p.api_key.as_ref().is_some_and(|k| !k.is_empty());
                v.as_object_mut().map(|o| o.remove("api_key"));
                v["apiKeySet"] = Value::Bool(key_set);
                v["credentialReady"] = Value::Bool(self.resolve_provider_key(p).is_some());
                v["modelsCached"] = Value::Bool(!self.models_for(&p.id).is_empty());
                v
            })
            .collect();
        // 各工作区生效 provider(绑定 > 宿主默认):计费徽标/自动刷新
        // 按「当前在用」取数,非默认工作区切换后计费跟切
        let workspace_providers: serde_json::Map<String, Value> = self
            .workspaces
            .read_recover()
            .iter()
            .map(|p| {
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                (name, Value::String(self.provider_for(p).id))
            })
            .collect();
        // 决策模型条目:明文不出视图(api_key 以「已设置」布尔呈现,
        // 与 providers 同惯例)
        let mut decision = serde_json::to_value(&file.decision).unwrap_or(Value::Null);
        let decision_key_set = file
            .decision
            .api_key
            .as_ref()
            .is_some_and(|k| !k.is_empty());
        if let Some(o) = decision.as_object_mut() {
            o.remove("apiKey");
            o.insert("apiKeySet".into(), Value::Bool(decision_key_set));
        }
        json!({
            "onboarded": file.onboarded,
            "providers": providers,
            "mcpServers": serde_json::to_value(&file.mcp_servers).unwrap_or(Value::Null),
            "mcpStatus": self.mcp_server_status(),
            "hookBridges": serde_json::to_value(&file.hook_bridges).unwrap_or(Value::Null),
            "decision": decision,
            "workspaces": serde_json::to_value(&file.workspaces).unwrap_or(Value::Null),
            "defaultProvider": self.default_provider().id,
            "workspaceProviders": Value::Object(workspace_providers),
            "busyEnter": file.busy_enter,
            "language": file.language,
            "appearance": file.appearance,
            "themeLight": file.theme_light,
            "themeDark": file.theme_dark,
            "cursorSteady": file.cursor_steady,
            "pinnedSessions": file.pinned_sessions,
            "pinnedWorkspaces": file.pinned_workspaces,
            "sessionOrder": file.session_order,
            "sessionsRoot": self.sessions_root.display().to_string(),
            // 通用区偏好行数据(preset / permission 选项与缺省)
            "presetOptions": self.presets(),
            "permissionOptions": self.permissions(),
            "defaultPreset": self.default_preset(),
            "defaultPermission": self.default_permission(),
        })
    }

    /// 内置 provider 目录(添加提供方流的预填数据;纯数据常量)
    pub fn provider_catalog(&self) -> Vec<crate::settings::CatalogEntry> {
        crate::settings::provider_catalog()
    }

    /// 界面语言偏好
    pub fn language(&self) -> String {
        self.settings.read().language.clone()
    }

    /// 设置界面语言偏好(落盘;白名单 = 桌面 `LOCALES` 的 locale id 词汇,
    /// 与 rust-i18n / gpui-component 同词表)
    pub fn set_language(&self, id: &str) -> Result<(), RpcError> {
        if !["zh-CN", "en"].contains(&id) {
            return Err(RpcError::bad_request("不支持的语言"));
        }
        self.settings
            .update(|s| s.language = id.to_string())
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// 外观偏好(light / dark / system)
    pub fn appearance(&self) -> String {
        self.settings.read().appearance.clone()
    }

    /// 设置外观偏好(落盘)
    pub fn set_appearance(&self, id: &str) -> Result<(), RpcError> {
        if !["light", "dark", "system"].contains(&id) {
            return Err(RpcError::bad_request("未知外观"));
        }
        self.settings
            .update(|s| s.appearance = id.to_string())
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// 主题偏好(浅盘主题名;空串 = Liuma 默认)
    pub fn theme_light(&self) -> String {
        self.settings.read().theme_light.clone()
    }

    /// 主题偏好(深盘主题名;空串 = Liuma 默认)
    pub fn theme_dark(&self) -> String {
        self.settings.read().theme_dark.clone()
    }

    /// 设置主题偏好(落盘;不做名单校验——registry 只存字符串,
    /// 名单在桌面侧加载后存在,切换入口在桌面侧校验)
    pub fn set_theme_light(&self, name: &str) -> Result<(), RpcError> {
        self.settings
            .update(|s| s.theme_light = name.to_string())
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// 设置主题偏好(深盘;同 [`Self::set_theme_light`])
    pub fn set_theme_dark(&self, name: &str) -> Result<(), RpcError> {
        self.settings
            .update(|s| s.theme_dark = name.to_string())
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// 光标常亮偏好(落盘;生效链在桌面侧 Theme 全局)
    pub fn set_cursor_steady(&self, steady: bool) -> Result<(), RpcError> {
        self.settings
            .update(|s| s.cursor_steady = steady)
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// 光标常亮偏好(开机应用;与 [`Self::set_cursor_steady`] 同源)
    pub fn cursor_steady(&self) -> bool {
        self.settings.read().cursor_steady
    }

    /// 默认工作区的默认 preset(设置通用区 Agent 预设行)
    pub fn default_preset(&self) -> String {
        let key = project_key(&self.default_workspace().display().to_string());
        self.settings
            .read()
            .workspace(&key)
            .preset
            .unwrap_or_else(|| "standard".into())
    }

    /// 设置默认 preset(落盘为默认工作区默认;新会话/冷装配沿用)
    pub fn set_default_preset(&self, preset: &str) -> Result<(), RpcError> {
        if !self.presets().iter().any(|p| p["id"] == preset) {
            return Err(RpcError::bad_request("未知 preset"));
        }
        let key = project_key(&self.default_workspace().display().to_string());
        self.settings
            .update(|s| s.workspaces.entry(key).or_default().preset = Some(preset.to_string()))
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// 运行中 Enter 行为偏好(queue / steer)
    pub fn busy_enter(&self) -> String {
        self.settings.read().busy_enter.clone()
    }

    /// 设置运行中 Enter 行为偏好(落盘)
    pub fn set_busy_enter(&self, behavior: &str) -> Result<(), RpcError> {
        if !["queue", "steer"].contains(&behavior) {
            return Err(RpcError::bad_request("未知 Enter 行为"));
        }
        self.settings
            .update(|s| s.busy_enter = behavior.to_string())
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// onboarding 完成态落盘
    pub fn set_onboarded(&self) -> Result<(), RpcError> {
        self.settings
            .update(|s| s.onboarded = true)
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// provider 注册表(设置页 Models 区)
    pub fn providers(&self) -> Vec<ProviderEntry> {
        self.settings.read().providers
    }

    /// MCP server 注册表(设置页清单;enabled 才随 attach 桥接)
    pub fn mcp_servers(&self) -> Vec<crate::settings::McpServerEntry> {
        self.settings.read().mcp_servers.clone()
    }

    /// MCP server 最近连接状态(设置页/详情页状态行;attach 回调更新)
    pub fn mcp_server_status(&self) -> Value {
        let map = self.mcp_status.lock_recover();
        json!({
            "servers": map
                .iter()
                .map(|(id, (status, error))| {
                    json!({ "id": id, "status": status, "error": error })
                })
                .collect::<Vec<_>>(),
        })
    }

    /// 新增/更新 MCP server(id 是工具公共名成分:ASCII 字母/数字/下划线/
    /// 连字符;command 必填)。保存即生效:端口池对照 enabled 清单同步,
    /// 启用 → 立即连接,所有会话共享
    pub fn upsert_mcp_server(
        self: &Arc<Self>,
        entry: crate::settings::McpServerEntry,
    ) -> Result<(), RpcError> {
        self.upsert_mcp_server_entry(entry)?;
        self.sync_mcp_ports();
        Ok(())
    }

    /// 校验 + 落盘(不触端口;import 批量导入时避免逐条启停)
    fn upsert_mcp_server_entry(
        &self,
        entry: crate::settings::McpServerEntry,
    ) -> Result<(), RpcError> {
        if entry.id.is_empty()
            || !entry
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(RpcError::bad_request(
                "id 仅限 ASCII 字母/数字/下划线/连字符",
            ));
        }
        // 传输形态校验:有 url = http(url 必填、command 留空);
        // 否则 stdio(command 必填)
        if entry.is_http() {
            if entry.url.as_ref().is_none_or(|u| u.trim().is_empty()) {
                return Err(RpcError::bad_request("http 传输需要 url"));
            }
        } else if entry.command.trim().is_empty() {
            return Err(RpcError::bad_request("command 不能为空"));
        }
        self.settings
            .update(
                |s| match s.mcp_servers.iter_mut().find(|e| e.id == entry.id) {
                    Some(existing) => *existing = entry.clone(),
                    None => s.mcp_servers.push(entry.clone()),
                },
            )
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))
    }

    /// 从 JSON 批量导入 MCP servers(mcpServers 映射或单 server 形态;
    /// 任一条目非法整体拒绝)。返回导入数量。导入完成统一同步端口池。
    pub fn import_mcp_servers_json(self: &Arc<Self>, text: &str) -> Result<usize, RpcError> {
        let entries = crate::settings::parse_mcp_servers_json(text)
            .map_err(|e| RpcError::bad_request(e.to_string()))?;
        let count = entries.len();
        for entry in entries {
            self.upsert_mcp_server_entry(entry)?;
        }
        self.sync_mcp_ports();
        Ok(count)
    }

    /// 移除 MCP server(端口立即停机,工具面随池收敛消失)
    pub fn remove_mcp_server(self: &Arc<Self>, id: &str) -> Result<(), RpcError> {
        self.settings
            .update(|s| s.mcp_servers.retain(|e| e.id != id))
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        self.sync_mcp_ports();
        Ok(())
    }

    /// hooks 桥清单(设置页读取面)
    pub fn hook_bridges(&self) -> Vec<crate::settings::HookBridgeEntry> {
        self.settings.read().hook_bridges.clone()
    }

    /// 审批风险评审(advisory;fail-open):`[decision.approvals].enabled`
    /// 且会话已装配决策端口才有。返回 None = 无标注(功能关/评审失败/
    /// 应答形状不符)。挂接点在 approval=never 短路之后——never 零调用,
    /// 评审只发生在真人会被问到的路径。
    async fn review_approval_risk(
        self: &Arc<Self>,
        session_id: &str,
        input: liuma_decision::scenarios::approvals::ReviewInput,
    ) -> Option<Value> {
        let (port, model) = {
            let slots = self.sessions.read_recover();
            let slot = slots.get(session_id)?;
            let inner = slot.inner().ok()?;
            let runtime = inner.decision.as_ref()?;
            let settings = runtime.settings.lock_recover().clone();
            if !settings.approvals.enabled {
                return None;
            }
            (Arc::clone(&runtime.port), settings.model.clone())
        };
        let reviewer = liuma_decision::scenarios::approvals::JevApprovalReviewer::new(port, model);
        let note =
            liuma_decision::scenarios::approvals::ApprovalReviewer::review(&reviewer, &input)
                .await?;
        Some(json!({
            "level": note.level,
            "label": note.label,
            "detail": note.detail,
        }))
    }

    /// hooks ask 的宿主审批面闭包(拍板 3;调用 HookPortImpl 侧经
    /// ToolApprovalFn 三参形态)。无会话/闲时 = Unavailable(fail-closed)。
    pub(crate) fn hook_tool_approval(
        self: &Arc<Self>,
        session_id: &str,
    ) -> liuma_hooks::service::ToolApprovalFn {
        let host = Arc::clone(self);
        let sid = session_id.to_string();
        Arc::new(move |tool_name, args_summary, reason| {
            let host = Arc::clone(&host);
            let sid = sid.clone();
            Box::pin(async move {
                // 与升级审批同语义的闲时校验(审批必须被 open turn 包住)
                {
                    let slots = host.sessions.read_recover();
                    let Some(slot) = slots.get(&sid) else {
                        return liuma_hooks::service::ToolApprovalOutcome::Unavailable;
                    };
                    if !slot.running.load(std::sync::atomic::Ordering::Relaxed) {
                        return liuma_hooks::service::ToolApprovalOutcome::Unavailable;
                    }
                }
                host.request_tool_approval(&sid, &tool_name, &args_summary, &reason)
                    .await
            })
        })
    }

    /// 通用工具级审批面(拍板 3;hooks ask + 未来 MCP per-tool allowlist
    /// 共用):审计对照落(approval/asked kind=tool)→ approval=never 入口
    /// 即拒 → 问询骑问答通道(intent=tool-approval,允许一次/拒绝)→
    /// decided 收口。drop 守卫语义与 request_escalation 一致。
    pub async fn request_tool_approval(
        self: &Arc<Self>,
        session_id: &str,
        tool_name: &str,
        args_summary: &str,
        reason: &str,
    ) -> liuma_hooks::service::ToolApprovalOutcome {
        use liuma_hooks::service::ToolApprovalOutcome;
        let log = {
            let slots = self.sessions.read_recover();
            let Some(slot) = slots.get(session_id) else {
                return ToolApprovalOutcome::Unavailable;
            };
            if !slot.running.load(std::sync::atomic::Ordering::Relaxed) {
                return ToolApprovalOutcome::Unavailable;
            }
            let Ok(inner) = slot.inner() else {
                return ToolApprovalOutcome::Unavailable;
            };
            Arc::clone(&inner.log)
        };
        let audit_id = Uuid::now_v7().to_string();
        let splice = |ev: EventEnvelope| splice_event(&log, ev);

        // approval=never:入口即拒(不可绕过)——审计对仍落,评审员零调用
        if self.session_approval(session_id) == "never" {
            let asked = splice(EventEnvelope::new(
                "approval/asked",
                now_ms() as i64,
                json!({
                    "id": audit_id,
                    "kind": "tool",
                    "toolName": tool_name,
                    "reason": if reason.is_empty() { format!("approval required for {tool_name}") } else { reason.to_string() },
                    "argsSummary": args_summary,
                }),
            ));
            if asked.is_none() {
                return ToolApprovalOutcome::Unavailable;
            }
            splice(decided_envelope(&audit_id, "rejected"));
            return ToolApprovalOutcome::Rejected;
        }

        // 风险评审(advisory,fail-open):标注进 asked 载荷与问询卡两处
        let risk = self
            .review_approval_risk(
                session_id,
                liuma_decision::scenarios::approvals::ReviewInput {
                    tool_name: tool_name.to_string(),
                    command: args_summary.to_string(),
                    target_mode: String::new(),
                    justification: reason.to_string(),
                },
            )
            .await;
        let mut asked_data = json!({
            "id": audit_id,
            "kind": "tool",
            "toolName": tool_name,
            "reason": if reason.is_empty() { format!("approval required for {tool_name}") } else { reason.to_string() },
            "argsSummary": args_summary,
        });
        if let Some(risk) = &risk {
            asked_data["risk"] = risk.clone();
        }
        let asked = splice(EventEnvelope::new(
            "approval/asked",
            now_ms() as i64,
            asked_data,
        ));
        if asked.is_none() {
            // 落账失败绝不返回决定(审计原子性)
            return ToolApprovalOutcome::Unavailable;
        }
        // 问询(骑问答通道;通用问答卡两选项;rpc_id 由 ask_questions 分配)
        let mut question_data = json!({ "toolName": tool_name, "argsSummary": args_summary });
        if let Some(risk) = &risk {
            question_data["risk"] = risk.clone();
        }
        let question = Question {
            id: audit_id.clone(),
            question: if reason.is_empty() {
                format!("允许运行 {tool_name}?")
            } else {
                format!("允许运行 {tool_name}?({reason})")
            },
            header: Some("工具审批".into()),
            detail: Some(json!({ "argsSummary": args_summary }).to_string()),
            options: Some(vec![
                QuestionOption {
                    label: "允许一次".into(),
                    description: Some("仅本次调用".into()),
                },
                QuestionOption {
                    label: "拒绝".into(),
                    description: None,
                },
            ]),
            multi_select: Some(false),
            intent: Some(json!({ "kind": "tool-approval" })),
            data: Some(question_data),
        };
        match self
            .ask_questions(
                session_id,
                // 骑问答通道的工具审批:无行归属、必须先有答案才放行(阻塞)
                "",
                &[liuma_tools::QuestionItem {
                    id: question.id.clone(),
                    question: question.question.clone(),
                    header: question.header.clone(),
                    options: vec![
                        liuma_tools::QuestionOption {
                            label: "允许一次".into(),
                            description: Some("仅本次调用".into()),
                        },
                        liuma_tools::QuestionOption {
                            label: "拒绝".into(),
                            description: None,
                        },
                    ],
                    multi_select: false,
                }],
                -1,
            )
            .await
        {
            Ok(answer) => {
                // 应答 = encode_answers JSON;按选项 label 判定(单选,
                // 允许一次 / 拒绝)
                let allowed = serde_json::from_str::<Value>(&answer)
                    .ok()
                    .and_then(|v| {
                        v["answers"][0]["selected"].as_array().map(|sel| {
                            sel.iter()
                                .filter_map(|s| s.as_str())
                                .any(|s| s == "允许一次")
                        })
                    })
                    .unwrap_or(false);
                let outcome = if allowed {
                    ToolApprovalOutcome::AllowedOnce
                } else {
                    ToolApprovalOutcome::Rejected
                };
                splice(decided_envelope(
                    &audit_id,
                    if allowed { "allowed-once" } else { "rejected" },
                ));
                outcome
            }
            Err(_) => {
                splice(decided_envelope(&audit_id, "cancelled"));
                ToolApprovalOutcome::Cancelled
            }
        }
    }

    /// 构建 hooks 运行时(attach 装配;M4.2):enabled 桥逐个读配置,
    /// 读不到/解析不了 ⇒ warn + 该桥不注册;全部失败/无配置 =
    /// None(引擎直通)。config_path 相对路径按进程启动 cwd 解析。
    fn build_hook_service(&self) -> Option<Arc<liuma_hooks::HookService>> {
        let entries: Vec<crate::settings::HookBridgeEntry> = self
            .settings
            .read()
            .hook_bridges
            .iter()
            .filter(|e| e.enabled)
            .cloned()
            .collect();
        if entries.is_empty() {
            return None;
        }
        let mut bridges = Vec::new();
        for entry in entries {
            let dialect = match entry.dialect.as_str() {
                "claude-code" => liuma_hooks::config::BridgeDialect::ClaudeCode,
                _ => liuma_hooks::config::BridgeDialect::Codex,
            };
            // 展开 leading `~`(Rust std 不做展开;用户常填 ~/hooks.json)
            let expanded = entry.config_path.strip_prefix("~/").map(|rest| {
                PathBuf::from(
                    std::env::var_os("HOME")
                        .or_else(|| std::env::var_os("USERPROFILE"))
                        .unwrap_or_default(),
                )
                .join(rest)
            });
            let path = expanded.unwrap_or_else(|| PathBuf::from(&entry.config_path));
            let raw: Value = match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
            {
                Ok(v) => v,
                Err(e) => {
                    warn!(
                        "hooks: could not load hook config \"{}\": {e} — no hooks registered (bridge {})",
                        entry.config_path, entry.id
                    );
                    continue;
                }
            };
            let parsed = match liuma_hooks::config::parse_hook_config(
                dialect,
                &raw,
                entry.plugin_root.as_deref(),
                entry.project_dir.as_deref(),
            ) {
                Ok(p) => p,
                Err(e) => {
                    warn!(
                        "hooks: could not load hook config \"{}\": {e} — no hooks registered (bridge {})",
                        entry.config_path, entry.id
                    );
                    continue;
                }
            };
            for skipped in &parsed.skipped {
                debug!(
                    "hooks: skipping {} on {} ({})",
                    skipped.reason, skipped.event, entry.id
                );
            }
            bridges.push(liuma_hooks::HookService::bridge(
                dialect,
                parsed.config,
                entry.project_dir.clone(),
                entry.default_timeout_ms,
                entry.stderr_summary_max_chars,
            ));
        }
        if bridges.is_empty() {
            return None;
        }
        Some(Arc::new(liuma_hooks::HookService::new(
            bridges,
            CancelToken::new(),
        )))
    }

    /// 构建 HookPort 并对全部附着会话热下发(保存配置即生效;turn 边界
    /// 换装,不中断运行中 turn)。配置解析全部失败 ⇒ 下发 None(卸载)。
    fn broadcast_hook_ports(self: &Arc<Self>) {
        let service = self.build_hook_service();
        let slots: Vec<String> = {
            let slots = self.sessions.read_recover();
            slots.keys().cloned().collect()
        };
        for sid in slots {
            let Some(slot) = self.get_slot(&sid) else {
                continue;
            };
            let Some(inner) = slot.inner.get() else {
                continue;
            };
            let bridge_port: Option<Arc<dyn liuma_agent_loop::hooks::HookPortObj>> =
                service.as_ref().map(|svc| {
                    let sink: liuma_hooks::HookSink =
                        hook_event_sink(&sid, &inner.log, &inner.traj, &self.mux);
                    let ws_root = self.resolve_session(&sid).0;
                    Arc::new(liuma_hooks::service::HookPortImpl {
                        service: Arc::clone(svc),
                        session_id: sid.clone(),
                        workspace: ws_root.clone(),
                        sink,
                        model: String::new(),
                        approval: Some(self.hook_tool_approval(&sid)),
                        sandbox: Some(liuma_sandbox::SandboxPolicy::workspace_write(
                            ws_root.clone(),
                        )),
                    }) as Arc<dyn liuma_agent_loop::hooks::HookPortObj>
                });
            // 决策场景钩子并入(HookChain 最严格者胜;无桥时哨兵单独在场)
            let port = compose_hook_chain(
                bridge_port,
                decision_hooks(&inner.decision, &sid, &inner.log, &inner.traj, &self.mux),
            );
            let _ = inner.driver_cmd.send(DriverCmd::SetHooks(port));
        }
    }

    /// 折叠价值裁定器热下发(决策场景开关变化;与 `broadcast_hook_ports`
    /// 同一条热生效路:保存配置即对全部附着会话换装)
    fn broadcast_value_judge(self: &Arc<Self>) {
        let slots: Vec<String> = {
            let slots = self.sessions.read_recover();
            slots.keys().cloned().collect()
        };
        for sid in slots {
            let Some(slot) = self.get_slot(&sid) else {
                continue;
            };
            let Some(inner) = slot.inner.get() else {
                continue;
            };
            let port = fold_judge_port(&inner.decision, &sid, &inner.log, &inner.traj, &self.mux);
            let _ = inner.driver_cmd.send(DriverCmd::SetValueJudge(port));
        }
    }

    /// 新增/更新 hooks 桥(id 唯一;dialect 只认 claude-code|codex;
    /// config_path 必填)。变更 = 下次 attach 生效(配置进程级)。
    pub fn upsert_hook_bridge(
        self: &Arc<Self>,
        entry: crate::settings::HookBridgeEntry,
    ) -> Result<(), RpcError> {
        if entry.id.is_empty()
            || !entry
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(RpcError::bad_request(
                "id 仅限 ASCII 字母/数字/下划线/连字符",
            ));
        }
        if !matches!(entry.dialect.as_str(), "claude-code" | "codex") {
            return Err(RpcError::bad_request("dialect 仅限 claude-code 或 codex"));
        }
        if entry.config_path.trim().is_empty() {
            return Err(RpcError::bad_request("configPath 不能为空"));
        }
        self.settings
            .update(
                |s| match s.hook_bridges.iter_mut().find(|e| e.id == entry.id) {
                    Some(existing) => *existing = entry.clone(),
                    None => s.hook_bridges.push(entry.clone()),
                },
            )
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        // 热生效:保存即对全部附着会话换装(无需新会话/重启)
        self.broadcast_hook_ports();
        Ok(())
    }

    /// 移除 hooks 桥(热卸载:全部附着会话立即摘除钩子)
    pub fn remove_hook_bridge(self: &Arc<Self>, id: &str) -> Result<(), RpcError> {
        self.settings
            .update(|s| s.hook_bridges.retain(|e| e.id != id))
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        self.broadcast_hook_ports();
        Ok(())
    }

    /// 决策模型设置保存(设置页「决策模型」区,唯一配置面)。附着会话
    /// 的场景开关 **热生效**(端口/端点不变——端点变更下次 attach
    /// 生效),换装经既有 `DriverCmd::SetHooks` 路径。
    pub fn upsert_decision_settings(
        self: &Arc<Self>,
        mut entry: crate::settings::DecisionEntry,
    ) -> Result<(), RpcError> {
        // 明文不出视图 ⇒ 视图来的 entry 无 key:原值保留(与 provider
        // upsert 同惯例);设置文件/手填 key 不被 UI 开关翻转抹掉
        if entry.api_key.is_none() {
            entry.api_key = self.settings.read().decision.api_key.clone();
        }
        self.settings
            .update(|s| s.decision = entry.clone())
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        self.apply_decision_settings_live(&entry.to_settings());
        Ok(())
    }

    /// 决策设置热生效(附着会话):场景开关与钩子链立即换装,端口/
    /// 端点不变(变更下次 attach 生效)。设置页保存与设置文件外部编辑
    /// 两条路共用——两条路都经 settings 落地,行为对称
    fn apply_decision_settings_live(self: &Arc<Self>, settings: &liuma_app::DecisionSettings) {
        {
            let slots = self.sessions.read_recover();
            for slot in slots.values() {
                let Some(inner) = slot.inner.get() else {
                    continue;
                };
                if let Some(runtime) = &inner.decision {
                    *runtime.settings.lock_recover() = settings.clone();
                }
            }
        }
        self.broadcast_hook_ports();
        self.broadcast_value_judge();
    }

    /// 决策模型设置(设置页读取面)
    pub fn decision_settings(&self) -> crate::settings::DecisionEntry {
        self.settings.read().decision.clone()
    }

    /// 设置文件监视(外部编辑实时感知)。轮询 mtime
    /// (单文件 1s 间隔,零依赖);变更时吸收进内存并同步 MCP 端口池
    /// (mcp/status 帧自动广播;provider/模型等其余项各消费点读取即最新)。
    /// 决策区另发 `settings/changed` 帧(前端刷新快照)+ 热生效(与设置页
    /// 保存同路——手改文件与点开关行为一致)。
    /// Weak 引用:宿主全体释放即自停,不阻进程退出
    pub fn start_settings_watcher(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("settings-watch".into())
            .spawn(move || {
                let mut seen_decision = None;
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let Some(host) = host.upgrade() else { break };
                    if host.settings.reload_if_changed() {
                        host.sync_mcp_ports();
                        // 决策区:外部编辑热生效(场景开关即换钩子链;
                        // 与设置页保存同路——手改文件与点开关行为一致)
                        let entry = host.settings.read().decision.clone();
                        if seen_decision.as_ref() != Some(&entry) {
                            seen_decision = Some(entry.clone());
                            host.apply_decision_settings_live(&entry.to_settings());
                        }
                        // 前端重取快照(设置页开着也能即时反映外部编辑)
                        let _ = host.mux.send(frame("settings/changed", json!({})));
                    }
                    // 传输面热生效独立于 reload:UI 保存与外部编辑两条路
                    // 都经 settings 落地,指纹 diff 幂等且零成本
                    host.sync_provider_transports();
                }
            })
            .is_ok();
        if !spawned {
            warn!("[liuma-core] 设置监视线程创建失败(拉取式 reload 仍生效)");
        }
    }

    /// 端口池对照 settings enabled 清单同步:禁用/移除的端口停机并移除,
    /// 新增/配置变更的端口启动/重启(未变的不动)。设置动作与真实会话
    /// attach 前各调一次(attach 兜底恢复进程启动后尚未连接的存量清单)
    pub fn sync_mcp_ports(self: &Arc<Self>) {
        let enabled: Vec<crate::settings::McpServerEntry> = self
            .settings
            .read()
            .mcp_servers
            .iter()
            .filter(|e| e.enabled)
            .cloned()
            .collect();
        let wanted: std::collections::HashSet<&str> =
            enabled.iter().map(|e| e.id.as_str()).collect();
        let set_status = |id: &str, status: &str, error: &str| {
            self.mcp_status
                .lock_recover()
                .insert(id.to_string(), (status.to_string(), error.to_string()));
            let _ = self.mux.send(frame(
                "mcp/status",
                json!({ "server": id, "status": status, "error": error }),
            ));
        };
        // 停机:池中已不在 enabled 清单的端口(快照先行——for 表达式的
        // 锁 guard 会覆盖整个循环体,循环内再锁即自死锁)
        let held: Vec<String> = self.mcp_handles.lock_recover().keys().cloned().collect();
        for id in held {
            if !wanted.contains(id.as_str()) {
                if let Some(h) = self.mcp_handles.lock_recover().remove(&id) {
                    h.cancel.cancel();
                }
                if let Some(port) = self.mcp_pool.remove(&id) {
                    port.shutdown();
                }
                set_status(&id, "stopped", "");
            }
        }
        // 启动/重启:新增或配置变更
        for entry in enabled {
            let config = mcp_config_of(&entry);
            let stale = match self.mcp_handles.lock_recover().get(&entry.id) {
                Some(h) => h.config != config,
                None => true,
            };
            if !stale {
                continue;
            }
            // 旧端口停机(有则换新)
            if let Some(h) = self.mcp_handles.lock_recover().remove(&entry.id) {
                h.cancel.cancel();
            }
            if let Some(port) = self.mcp_pool.remove(&entry.id) {
                port.shutdown();
            }
            // 启动:后台连接(状态回调直写宿主状态表 + 三态帧广播)
            let cancel = CancelToken::new();
            let cb_host = Arc::clone(self);
            let cb_id = entry.id.clone();
            let on_status: liuma_mcp::StatusCallback = Arc::new(move |event| {
                let (status, error): (&str, String) = match &event {
                    liuma_mcp::McpStatusEvent::Connecting => ("connecting", String::new()),
                    liuma_mcp::McpStatusEvent::Ready => ("ready", String::new()),
                    liuma_mcp::McpStatusEvent::Reconnecting {
                        attempt,
                        max_attempts,
                        delay_ms,
                    } => (
                        // RS 原生:重连进度进状态面
                        "reconnecting",
                        format!("第 {attempt}/{max_attempts} 次,{delay_ms}ms 后重试"),
                    ),
                    liuma_mcp::McpStatusEvent::Failed(e) => ("failed", e.clone()),
                };
                cb_host
                    .mcp_status
                    .lock_recover()
                    .insert(cb_id.clone(), (status.into(), error.clone()));
                let _ = cb_host.mux.send(frame(
                    "mcp/status",
                    json!({ "server": cb_id, "status": status, "error": error }),
                ));
            });
            let port = {
                // 连接任务锚宿主后台 runtime(调用线程可能无 tokio 上下文)
                let _enter = self.mcp_rt.enter();
                let image_store: Arc<dyn liuma_mcp::ImageStorePort> = Arc::new(McpImageStore {
                    store: self.attachments.clone(),
                });
                liuma_mcp::McpServerPort::start(
                    config.clone(),
                    cancel.clone(),
                    Some(on_status),
                    Some(image_store),
                )
            };
            self.mcp_pool.upsert(entry.id.clone(), port);
            self.mcp_handles
                .lock_recover()
                .insert(entry.id.clone(), McpPortHandle { config, cancel });
        }
    }

    /// 新增/更新 provider(校验 id 形态、base_url 协议、方言、引用可解析;
    /// 变更后清该 provider 模型缓存,下次刷新重探)
    pub fn upsert_provider(&self, entry: ProviderEntry) -> Result<(), RpcError> {
        if entry.id.is_empty()
            || !entry
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            || entry.id.starts_with('-')
            || entry.id.ends_with('-')
        {
            return Err(RpcError::bad_request(
                "provider id 仅限小写字母/数字/连字符",
            ));
        }
        if !entry.base_url.starts_with("http://") && !entry.base_url.starts_with("https://") {
            return Err(RpcError::bad_request("base_url 须以 http(s):// 开头"));
        }
        // 方言取值域单一事实源在 liuma-llm(此前本处硬编码 4 项,
        // 与实际注册表 6 项不一致——deepseek 系曾被误拒)
        if !liuma_llm::DIALECT_NAMES.contains(&entry.dialect.as_str()) {
            return Err(RpcError::bad_request("未知方言"));
        }
        if let Some(r) = &entry.credential_ref
            && crate::credentials::parse_credential_ref(r).is_none()
        {
            return Err(RpcError::bad_request("凭据引用须为 env:NAME"));
        }
        self.settings
            .update(
                |s| match s.providers.iter_mut().find(|p| p.id == entry.id) {
                    Some(slot) => {
                        // api_key = None 意为「保留已存值」(编辑卡留空 = 不改
                        // 密钥;写入走 Some,清空密钥存空串)
                        let keep_key = entry.api_key.is_none().then(|| slot.api_key.clone());
                        *slot = entry.clone();
                        if let Some(k) = keep_key {
                            slot.api_key = k;
                        }
                    }
                    None => s.providers.push(entry.clone()),
                },
            )
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        self.models_cache.lock_recover().remove(&entry.id);
        // 传输面(api_key/base_url/dialect)变更即时生效:受影响空闲
        // 会话 detach,当前对话下次 prompt 即以新配置重装配
        self.sync_provider_transports();
        Ok(())
    }

    /// 删除 provider(悬空的工作区引用由 provider() 内置回落兜底;
    /// 条目连带其 api_key 一并移除)
    pub fn remove_provider(&self, id: &str) -> Result<(), RpcError> {
        self.settings
            .update(|s| s.providers.retain(|p| p.id != id))
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        self.models_cache.lock_recover().remove(id);
        Ok(())
    }

    /// 工作区默认 provider 落盘(按工作区名定位;不存在 = 未知工作区)
    pub fn set_workspace_provider(&self, ws_name: &str, provider_id: &str) -> Result<(), RpcError> {
        let ws = self
            .workspace_of(ws_name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        let known = self
            .settings
            .read()
            .providers
            .iter()
            .any(|p| p.id == provider_id);
        if !known {
            return Err(RpcError::bad_request("未知 provider"));
        }
        let key = project_key(&ws.display().to_string());
        self.settings
            .update(|s| s.workspaces.entry(key).or_default().provider = Some(provider_id.into()))
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        // 生效 provider 变了:该工作区的空闲附着会话 detach,下次
        // prompt 以新 provider 重装配(与 key 热生效同一收口语义)
        let ids: Vec<String> = self.sessions.read_recover().keys().cloned().collect();
        for id in ids {
            if self.resolve_session(&id).0 == ws {
                let _ = self.detach_if_idle(&id);
            }
        }
        Ok(())
    }

    /// 工作区默认选型落盘(hero 态:选中工作区但未开会话,模型/等级/
    /// 模式下拉没有会话可写,落这里——新会话冷装配读同一键)。
    ///
    /// 三个公开面各自的校验口径与对应会话级 setter 同源
    /// ([`Self::set_model`] / [`Self::set_effort`] / [`Self::set_preset`])。
    pub fn set_workspace_model(&self, ws_name: &str, model: &str) -> Result<(), RpcError> {
        let ws = self
            .workspace_of(ws_name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        let provider = self.provider_for(&ws);
        if !self.models_for(&provider.id).iter().any(|m| m == model) {
            return Err(RpcError::bad_request("未知模型"));
        }
        self.set_workspace_default(ws_name, |d| d.model = Some(model.into()))
    }

    /// 工作区默认路由成对落盘(hero 态;与 [`Self::set_route`] 同一校验
    /// 口径,provider+model 一次成对写——新会话冷装配读同一键)
    pub fn set_workspace_route(
        &self,
        ws_name: &str,
        provider_id: &str,
        model: &str,
    ) -> Result<(), RpcError> {
        let ws = self
            .workspace_of(ws_name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        let known = self
            .settings
            .read()
            .providers
            .iter()
            .any(|p| p.id == provider_id);
        if !known {
            return Err(RpcError::bad_request("未知 provider"));
        }
        if !self.models_for(provider_id).iter().any(|m| m == model) {
            return Err(RpcError::bad_request(format!(
                "模型 {model} 不在 provider {provider_id} 清单"
            )));
        }
        let key = project_key(&ws.display().to_string());
        self.settings
            .update(|s| {
                let d = s.workspaces.entry(key).or_default();
                d.provider = Some(provider_id.to_string());
                d.model = Some(model.to_string());
            })
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        // 生效默认变了:该工作区的空闲附着会话 detach,下次 prompt 重装配
        let ids: Vec<String> = self.sessions.read_recover().keys().cloned().collect();
        for id in ids {
            if self.resolve_session(&id).0 == ws {
                let _ = self.detach_if_idle(&id);
            }
        }
        Ok(())
    }

    /// 工作区默认推理等级落盘(hero 态选型面;语义同 [`Self::set_effort`])
    pub fn set_workspace_effort(&self, ws_name: &str, effort: &str) -> Result<(), RpcError> {
        if !self.efforts().iter().any(|e| e == effort) {
            return Err(RpcError::bad_request("未知推理等级"));
        }
        self.set_workspace_default(ws_name, |d| d.effort = Some(effort.into()))
    }

    /// 工作区默认 preset 落盘(hero 态选型面;语义同 [`Self::set_preset`])
    pub fn set_workspace_preset(&self, ws_name: &str, preset: &str) -> Result<(), RpcError> {
        if !self.presets().iter().any(|p| p["id"] == preset) {
            return Err(RpcError::bad_request("未知 preset"));
        }
        self.set_workspace_default(ws_name, |d| d.preset = Some(preset.into()))
    }

    /// 工作区默认项落盘共用体:定位工作区 → 落 `WorkspaceDefaults` →
    /// 该工作区空闲附着会话 detach(下次 prompt 以新配置重装配,与
    /// [`Self::set_workspace_provider`] 同一收口语义)
    fn set_workspace_default(
        &self,
        ws_name: &str,
        f: impl FnOnce(&mut crate::settings::WorkspaceDefaults),
    ) -> Result<(), RpcError> {
        let ws = self
            .workspace_of(ws_name)
            .ok_or_else(|| RpcError::bad_request("未知工作区"))?;
        let key = project_key(&ws.display().to_string());
        self.settings
            .update(|s| f(s.workspaces.entry(key).or_default()))
            .map_err(|e| RpcError::internal(format!("设置落盘失败:{e}")))?;
        let ids: Vec<String> = self.sessions.read_recover().keys().cloned().collect();
        for id in ids {
            if self.resolve_session(&id).0 == ws {
                let _ = self.detach_if_idle(&id);
            }
        }
        Ok(())
    }

    /// 凭据可解析态(设置页状态行;不回明文)
    pub fn credential_status(&self, provider_id: &str) -> bool {
        let provider = self.settings.read().provider(Some(provider_id));
        provider.id == provider_id && self.resolve_provider_key(&provider).is_some()
    }

    /// 重命名(标题覆盖;title/set 事件落档,source=user 钉住——
    /// 折叠序天然成立,后续自动生成停摆)
    pub async fn rename(self: &Arc<Self>, id: &str, title: &str) -> Result<(), RpcError> {
        let title = title.trim().chars().take(120).collect::<String>();
        if title.is_empty() {
            return Err(RpcError::bad_request("标题不可为空"));
        }
        self.append_title_event(id, &title, "user").await
    }

    /// 标题事件追加(驱动通道收口;title/set 落档 + 广播 + title 投影
    /// 帧下发——live 列表行即时更新,与旧 apply 路径的客户端面一致)
    async fn append_title_event(
        self: &Arc<Self>,
        id: &str,
        title: &str,
        source: &str,
    ) -> Result<(), RpcError> {
        let slot = self.attach(id)?;
        let inner = slot.inner()?;
        let (tx, rx) = oneshot::channel();
        inner
            .queue_tx
            .send(Job::SetTitle {
                title: title.to_string(),
                source: source.to_string(),
                reply: tx,
            })
            .map_err(|_| RpcError::internal("session worker 已退出"))?;
        rx.await
            .map_err(|_| RpcError::internal("session worker 已退出"))?
    }

    /// 标题辅助请求审计事件追加(派发前落档,fire-and-receive;失败不阻
    /// 断生成主流程——审计缺一行好过标题不生成)
    async fn append_title_llm_request(
        self: &Arc<Self>,
        id: &str,
        route: Value,
        messages: &[Value],
    ) {
        let Ok(slot) = self.attach(id) else {
            return;
        };
        let Ok(inner) = slot.inner() else {
            return;
        };
        let (tx, rx) = oneshot::channel::<Result<(), RpcError>>();
        if inner
            .queue_tx
            .send(Job::TitleLlmRequest {
                route,
                messages: messages.to_vec(),
                reply: tx,
            })
            .is_err()
        {
            return;
        }
        let _ = rx.await;
    }

    /// 会话标题(三源 latest-wins 读面):title/set 事件 > 遗留
    /// titles.json > None。派生回退(首条 user 投影)由消费侧 title_of
    /// 叠加。user 源钉住 = 事件序天然成立,
    /// 折叠不辨来源
    pub fn session_title(&self, id: &str) -> Option<String> {
        if let Some(t) = with_session_events(self, id, |log| {
            log.last_of("title/set")
                .and_then(|ev| ev.data["title"].as_str().map(str::to_string))
        })
        .flatten()
        {
            return Some(t);
        }
        self.titles.read_recover().get(id).cloned()
    }

    /// 4b:LLM 语义标题生成。
    ///
    /// 非会话面一次性调用(与 summary 同构,不经 invariant gate 的
    /// derive-and-compare):以首条 user/message 文本构造零工具请求 →
    /// 流式累积 → normalize → 写入 `titles` 映射(与手动 rename 同路径,
    /// rename 随时覆盖)。成功后以 `session/projection` 帧广播 title。
    ///
    /// 触发点:driver_loop 首 turn 的 user/message 落档后。in-flight 集合
    /// 去重(并发 turn 不重复生成;以「只在首条消息且尚无标题时生成」
    /// 等效实现取代显式 revision/supersede)。
    ///
    /// registry 无独立 tokio runtime;调用方(driver_loop)在 spawn 的
    /// tokio 任务里 await。fake 模式用注入的 [`self.fake_title`](测试演示),
    /// 真实模式用 `build_raw_transport` 的独立一次请求。
    async fn generate_llm_title(
        self: &Arc<Self>,
        id: &str,
        first_text: &str,
    ) -> Result<(), String> {
        // in-flight 去重:同会话已在生成则跳过(恢复式取锁:中毒也取回
        // 原值——此前 map_err 让标题生成整体失败)
        {
            let mut in_flight = self.title_gen_inflight.lock_recover();
            if !in_flight.insert(id.to_string()) {
                return Ok(()); // 已在生成;首个请求负责产出
            }
        }
        // 生成为异步任务;失败/完成都清 in-flight
        let host = self.clone();
        let id_owned = id.to_string();
        let first_text = first_text.to_string();
        let result = async move {
            // 已有人工/手动标题则不覆盖(rename 钉住后不再自动生成)
            if host.session_title(&id_owned).is_some() {
                return Ok(());
            }
            let (ws_root, _) = host.resolve_session(&id_owned);
            let provider = host.session_provider(&id_owned);
            let cfg = host.ws_config(&ws_root);
            let resolved = Resolved::resolve(
                liuma_app::ResolveArgs {
                    workspace: Some(ws_root.display().to_string()),
                    session: Some(host.slot_path(&id_owned).display().to_string()),
                    model: Some(host.session_model(&id_owned)),
                    preset: Some(host.session_preset(&id_owned)),
                    reasoning_effort: host.session_effort(&id_owned),
                    base_url: cfg.base_url.clone().or(Some(provider.base_url.clone())),
                    dialect: cfg.dialect.clone().or(Some(provider.dialect.clone())),
                    ..Default::default()
                },
                &ws_root.join("liuma.toml"),
            )
            .map_err(|e| format!("title 装配失败:{e}"))?;

            let header = title_request_header(&host.session_model(&id_owned));
            let messages = frame_title_messages(&first_text);

            if host.fake {
                // fake 模式标题来自注入的 fake_title(测试演示);未注入 =
                // 不生成,保持确定性回退标题(fake 不建真实 HTTP)。
                let fake = host.fake_title.lock_recover().clone();
                let title = fake.unwrap_or_default();
                if title.is_empty() {
                    return Ok(()); // 未注入:跳过,回退标题生效
                }
                host.accept_generated_title(&id_owned, &title)
                    .await
                    .map_err(|e| e.message)?;
                return Ok(());
            }
            let key = host
                .resolve_provider_key(&provider)
                .ok_or_else(|| "provider 凭据缺席".to_string())?;
            let mut transport = liuma_app::build_raw_transport(
                &resolved,
                &key,
                Some(Arc::new(host.attachments.clone())),
            )
            .map_err(|e| format!("title transport 构建失败:{e}"))?;
            // 派发前审计(title/llm_request——标题调用从此在会话日志
            // 可见)。失败不阻生成主流程
            let route = json!({
                "provider": provider.id,
                "model": host.session_model(&id_owned),
            });
            host.append_title_llm_request(&id_owned, route, std::slice::from_ref(&messages))
                .await;
            // 60s 超时:部署旋钮非机制,取值倾向保守(国内端点首字
            // 延迟现实,liuma 保持宽窗)
            let events = tokio::time::timeout(
                Duration::from_secs(60),
                transport.stream(&header, &messages),
            )
            .await
            .map_err(|_| "title 超时 60s".to_string())?
            .map_err(|e| e.to_string())?;
            let title = title_from_events(&events);

            if title.is_empty() {
                return Err("title 模型未产出文本".to_string());
            }
            host.accept_generated_title(&id_owned, &title)
                .await
                .map_err(|e| e.message)?;
            Ok(())
        }
        .await;

        // 清 in-flight(恢复式取锁:中毒也清——跳过会让该会话的标题生成
        // 永久被认为「在途」)
        self.title_gen_inflight
            .lock_recover()
            .remove(&id.to_string());
        if let Err(e) = &result {
            warn!("[liuma-core] LLM 标题生成失败 {id}: {e}");
        }
        result
    }

    /// 接受生成的标题(title/set 事件追加,source=provider;追加前复查
    /// user 钉住——堵「生成期间 rename」竞态,与旧 apply 的 or_insert
    /// 语义同向)。广播由驱动侧落档路径统一完成
    async fn accept_generated_title(
        self: &Arc<Self>,
        id: &str,
        title: &str,
    ) -> Result<(), RpcError> {
        if self.title_pinned(id) {
            return Ok(()); // 用户已钉,生成结果弃用
        }
        self.append_title_event(id, title, "provider").await
    }

    /// 会话标题是否被用户钉住(任一 title/set 的 source=user;钉住
    /// 语义:自动生成在钉住后停摆)
    fn title_pinned(&self, id: &str) -> bool {
        with_session_events(self, id, |log| {
            log.collect_of_types(&["title/set"])
                .iter()
                .any(|ev| ev.data["source"]["kind"].as_str() == Some("user"))
        })
        .unwrap_or(false)
    }

    /// fake 模式注入脚本(每段对应一次 stream 调用;测试用)
    pub fn set_fake_script(&self, script: Vec<Vec<LlmEvent>>) {
        *self.fake_script.lock_recover() = script;
    }

    /// fake 会话追加原生工具(测试缝;非子代理 attach 取走全部)。
    /// 工具持有自己的注册表/通知口——待测链路的接线由调用方完成
    pub fn set_fake_extra_tools(&self, tools: Vec<Box<dyn liuma_agent_loop::tools::ToolPortObj>>) {
        self.fake_extra_tools.lock_recover().extend(tools);
    }

    /// fake 模式注入 LLM 标题输出(测试/演示用;None 默认 = fake 不生成)
    pub fn set_fake_title(&self, title: Option<String>) {
        *self.fake_title.lock_recover() = title;
    }

    /// 会话的模型源信息(翻译器 assistant source 块、统计轮桶的
    /// `provider/model` 标签):取该会话的生效路由([`Self::resolve_route`])。
    ///
    /// 此前共四处各拼一份:装配方言 + 默认模型(直播)、装配方言 + 会话
    /// 模型(历史翻译)、provider id(冷读统计)、工作区 provider(基线)
    /// ——会话切过模型后它产出的消息仍被标成默认模型,统计面板同一轮
    /// 直播与冷读显示两个不同的提供方
    pub fn route_info(&self, id: &str) -> ProviderInfo {
        let route = self.resolve_route(id);
        ProviderInfo {
            provider: route.provider.id,
            model: route.model,
        }
    }

    /// mux 总线订阅端(桌面桥接层扇出)
    pub fn mux_subscribe(&self) -> broadcast::Receiver<ServerRequest> {
        self.mux.subscribe()
    }

    /// host 总线订阅端
    pub fn host_subscribe(&self) -> broadcast::Receiver<ServerRequest> {
        self.host.subscribe()
    }

    /// 默认工作区目录(清单第 0 位;describe cwd / 凭据 / 计费等工作区锚点)
    pub fn workspace(&self) -> PathBuf {
        self.default_workspace()
    }

    /// 会话文件目录:<root>/sessions/<projectKey(ws)>/<id>/session.jsonl
    fn slot_path(&self, id: &str) -> PathBuf {
        let (ws, stem) = self.resolve_session(id);
        self.sessions_root
            .join(project_key(&ws.display().to_string()))
            .join(&stem)
            .join("session.jsonl")
    }

    /// 会话日志路径(公开;测试/外部按 id 定位)
    pub fn session_log_path(&self, id: &str) -> PathBuf {
        self.slot_path(id)
    }

    fn get_slot(&self, id: &str) -> Option<Arc<SessionSlot>> {
        self.sessions.read_recover().get(id).cloned()
    }

    fn register_slot(&self, id: &str, path: PathBuf) -> Arc<SessionSlot> {
        self.sessions
            .write_recover()
            .entry(id.to_string())
            .or_insert_with(|| {
                Arc::new(SessionSlot {
                    id: id.to_string(),
                    path,
                    inner: std::sync::OnceLock::new(),
                    running: std::sync::atomic::AtomicBool::new(false),
                    assembly: Mutex::new(()),
                    assembly_started: std::sync::atomic::AtomicUsize::new(0),
                })
            })
            .clone()
    }

    // ── 会话数据面 ─────────────────────────────────────────────────

    /// 清单派生事实(blank/日志侧标题)读取:stat 指纹未变直接命中缓存。
    /// list_sessions 与归档清单共用(归档日志路径作键天然成立)
    fn cached_list_facts(&self, log: &Path) -> (bool, Option<String>, Option<String>) {
        let text_meta = log.metadata().ok().and_then(|m| {
            let len = m.len();
            let mtime = m.modified().ok()?;
            Some((len, mtime))
        });
        match text_meta {
            Some((len, mtime)) => {
                let mut cache = self.list_cache.lock_recover();
                match cache.get(log) {
                    Some(facts) if facts.len == len && facts.mtime == mtime => (
                        facts.blank,
                        facts.log_title.clone(),
                        facts.set_title.clone(),
                    ),
                    _ => {
                        let (blank, log_title, set_title) = derive_list_facts(log);
                        cache.insert(
                            log.to_path_buf(),
                            ListFacts {
                                len,
                                mtime,
                                blank,
                                log_title: log_title.clone(),
                                set_title: set_title.clone(),
                            },
                        );
                        (blank, log_title, set_title)
                    }
                }
            }
            // stat 失败的病态路径:原样即时读(缓存旁路)
            None => derive_list_facts(log),
        }
    }

    /// session.list:各工作区顶层 *.jsonl 扫描 + 运行态。
    /// 非默认工作区会话 id = "<ws 名>/<stem>"
    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        let mut items: Vec<SessionSummary> = Vec::new();
        let workspaces = self.workspaces.read_recover().clone();
        let default_name = self.default_workspace_name();
        for ws in &workspaces {
            let ws_name = ws
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let prefix = if ws_name == default_name {
                String::new()
            } else {
                format!("{ws_name}/")
            };
            let entries = match std::fs::read_dir(
                self.sessions_root
                    .join(project_key(&ws.display().to_string())),
            ) {
                Ok(e) => e,
                // 该项目目录不存在 = 无会话
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                // 会话 = 项目目录下的会话子目录(含 session.jsonl);.archive 除外
                let path = entry.path();
                if !path.is_dir() || path.file_name().is_none_or(|n| n == ".archive") {
                    continue;
                }
                let Some(stem) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let log = path.join("session.jsonl");
                if !log.exists() {
                    continue;
                }
                let id = format!("{prefix}{stem}");
                let (parent_id, origin) = read_session_header(&path);
                let running = self
                    .get_slot(&id)
                    .map(|s| s.running.load(std::sync::atomic::Ordering::Relaxed))
                    .unwrap_or(false);
                let updated_at = log
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                // 派生事实(blank/日志侧标题)经 stat 缓存:全文读仅为
                // 「contains turn/start + 首条 user/message + title/set 末条」,
                // 清单高频重拉下是主要读放大;stat 未变直接复用
                let (blank, log_title, set_title) = self.cached_list_facts(&log);
                // title 投影:title/set 事件(新真值)> 遗留 titles.json >
                // 首条 user/message 内容(60 字)
                let title = set_title
                    .or_else(|| self.titles.read_recover().get(&id).cloned())
                    .or(log_title);
                let projections = title.map(|t| Projections {
                    // 清单场景不统计 seq(0 = 未统计,客户端只读 values.title)
                    as_of_seq: 0,
                    values: serde_json::json!({ "title": t }),
                });
                items.push(SessionSummary {
                    session_id: id,
                    updated_at,
                    running,
                    blank,
                    projections,
                    parent_session_id: parent_id,
                    origin,
                    cwd: Some(ws.display().to_string()),
                    agent_preset: None,
                });
            }
        }
        items.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        items
    }

    /// session.create:新建空会话文件并广播 host 帧。
    /// workspace 给定时在该工作区建(id 带 "<ws 名>/" 前缀);preset 记覆盖
    pub fn create_session(
        &self,
        session_id: Option<String>,
        preset: Option<String>,
        workspace: Option<String>,
    ) -> String {
        let prefix = match workspace.as_deref() {
            Some(w) => match self.workspace_of(w) {
                Some(_) => format!("{w}/"),
                None => {
                    warn!("[liuma-core] session.create:未知工作区 {w:?},会话落默认工作区");
                    String::new()
                }
            },
            None => String::new(),
        };
        let id = session_id
            .map(|s| format!("{prefix}{s}"))
            .unwrap_or_else(|| format!("{prefix}s-{}", Uuid::new_v4().simple()));
        let path = self.slot_path(&id);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, "");
        }
        if let Some(p) = preset.as_deref()
            && self.presets().iter().any(|x| x["id"] == p)
        {
            self.preset_overrides
                .write_recover()
                .insert(id.clone(), p.to_owned());
        }
        self.register_slot(&id, path);
        let (ws_root, _) = self.resolve_session(&id);
        let _ = self.host.send(frame(
            "host/session-added",
            serde_json::to_value(HostSessionAdded {
                session_id: id.clone(),
                blank: true,
                parent_session_id: None,
                origin: None,
                cwd: Some(ws_root.display().to_string()),
                agent_preset: preset,
            })
            .unwrap_or(Value::Null),
        ));
        id
    }

    /// 建 subagent 子会话(带血缘 header:parent + origin:'subagent')。
    /// 与普通会话同 slot 布局,list_sessions 据此暴露血缘。
    pub fn create_subagent_session(&self, parent_id: &str) -> String {
        let prefix = match parent_id.split_once('/') {
            Some((ws, _)) if self.workspace_of(ws).is_some() => format!("{ws}/"),
            _ => String::new(),
        };
        let new_id = format!("{prefix}s-a{}", Uuid::new_v4().simple());
        let log = self.slot_path(&new_id);
        let slot = log
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| log.clone());
        let _ = std::fs::create_dir_all(&slot);
        if !log.exists() {
            let _ = std::fs::write(&log, "");
        }
        write_session_header(&slot, Some(parent_id), Some("subagent"));
        // 子代理权限 seed(delegation):继承父显式
        // sandbox override,审批钉 'never' 且都带 source:'delegation'。写成
        // 日志事件(与全库权限模型一致,子代理冷重放 fold 同源)。
        {
            let parent_sandbox = self.session_sandbox_mode(parent_id).to_string();
            if let Ok(backend) = liuma_host::JsonlBackend::open(&log) {
                let mut sandbox = EventEnvelope::new(
                    "sandbox/mode",
                    now_ms() as i64,
                    json!({
                        "mode": parent_sandbox,
                        "source": "delegation",
                    }),
                );
                sandbox.seq = 1;
                let mut approval = EventEnvelope::new(
                    "approval/policy",
                    now_ms() as i64,
                    json!({
                        "policy": "never",
                        "source": "delegation",
                    }),
                );
                approval.seq = 2;
                let _ = backend.append(&sandbox);
                let _ = backend.append(&approval);
            }
        }
        self.register_slot(&new_id, log.clone());
        let (ws_root, _) = self.resolve_session(&new_id);
        let _ = self.host.send(frame(
            "host/session-added",
            serde_json::to_value(HostSessionAdded {
                session_id: new_id.clone(),
                blank: true,
                parent_session_id: Some(parent_id.into()),
                origin: Some("subagent".into()),
                cwd: Some(ws_root.display().to_string()),
                agent_preset: None,
            })
            .unwrap_or(Value::Null),
        ));
        new_id
    }

    /// 分叉:复制整份日志为新会话(同 preset/模型/权限沿用)
    pub fn fork_session(&self, id: &str, at_seq: Option<u64>) -> Result<String, RpcError> {
        let src = self.slot_path(id);
        if !src.exists() {
            return Err(RpcError::session_not_found(id));
        }
        // 源在跑时复制会撕裂、读尾会漂移(与 archive 同一防线):拒绝
        if self
            .sessions
            .read_recover()
            .get(id)
            .is_some_and(|slot| slot.running.load(std::sync::atomic::Ordering::Relaxed))
        {
            return Err(RpcError::bad_request("会话运行中,请先停止"));
        }
        // copy→读尾→append 与 attach 装配/其它冷路径互斥(见 AppendLocks)
        let append_lock = self.append_locks.lock_for(id);
        let _guard = append_lock.lock_recover();
        // 分叉留在同一工作区(沿用 id 前缀)
        let prefix = match id.split_once('/') {
            Some((ws, _)) if self.workspace_of(ws).is_some() => format!("{ws}/"),
            _ => String::new(),
        };
        let new_id = format!("{prefix}s-{}", Uuid::new_v4().simple());
        let dst = self.slot_path(&new_id);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RpcError::internal(format!("分叉目录创建失败:{e}")))?;
        }
        // 截断复制(锚点 at_seq 契约):边界 = 首个
        // seq ≥ at_seq 的 turn/end(含该整轮——轮尾按钮传收口 seq 即
        // 「从这一轮分叉」);锚点越过日志末尾或缺省 → 回落最后一个
        // 完成轮;锚点在档但其轮未收口 → fork-unavailable(不向前裁剪)
        let events = liuma_app::load_log(&src.display().to_string())
            .map_err(|e| RpcError::internal(format!("分叉读取源日志失败:{e}")))?;
        let last_completed = events
            .iter()
            .rev()
            .find(|ev| ev.r#type == "turn/end")
            .map(|ev| ev.seq);
        // 无任何完成轮(空白/种子会话)→ 回退全量复制(旧行为):
        // 末完成轮缺位时以末 seq 为界
        let last_seq = events.iter().next_back().map(|ev| ev.seq).unwrap_or(0);
        let cut_seq = match at_seq {
            Some(anchor) => {
                match events
                    .iter()
                    .find(|ev| ev.seq >= anchor && ev.r#type == "turn/end")
                    .map(|ev| ev.seq)
                {
                    Some(seq) => seq,
                    None => {
                        if events.iter().any(|ev| ev.seq >= anchor) {
                            return Err(RpcError {
                                code: "fork-unavailable".into(),
                                message: format!("锚点 seq {anchor} 所在轮尚未收口"),
                                details: Value::Null,
                            });
                        }
                        // 锚点越过日志末尾:末完成轮,无完成轮则全量
                        last_completed.unwrap_or(last_seq)
                    }
                }
            }
            None => last_completed.unwrap_or(last_seq),
        };

        // seq 自 1 连续(EventLog 守卫):前 cut_seq 行即完成轮前缀
        let src_content = std::fs::read_to_string(&src)
            .map_err(|e| RpcError::internal(format!("分叉读取失败:{e}")))?;
        {
            use std::io::Write as _;
            let mut out = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&dst)
                .map_err(|e| RpcError::internal(format!("分叉写入失败:{e}")))?;
            for (ix, line) in src_content.lines().enumerate() {
                if ix as u64 >= cut_seq {
                    break;
                }
                let _ = writeln!(out, "{line}");
            }
            // 血缘落档:seq = 截断边界 + 1(子日志连续性由 append 侧保证)
            let mut forked = EventEnvelope::new(
                "session/forked",
                now_ms() as i64,
                json!({ "parent": id, "atSeq": cut_seq }),
            );
            forked.seq = cut_seq + 1;
            let line = serde_json::to_string(&forked).unwrap_or_default();
            let _ = writeln!(out, "{line}");
        }
        // 沿用模型/preset/推理等级覆盖(权限随 fork 复制的日志事件,
        // 无需再记 override——事件已在子会话日志里)
        for (overrides, cur) in [
            (&self.model_overrides, self.session_model(id)),
            (&self.preset_overrides, self.session_preset(id)),
            (
                &self.effort_overrides,
                self.session_effort(id).unwrap_or_default(),
            ),
        ] {
            overrides.write_recover().insert(new_id.clone(), cur);
        }
        let (ws_root, _) = self.resolve_session(&new_id);
        let _ = self.host.send(frame(
            "host/session-added",
            serde_json::to_value(HostSessionAdded {
                session_id: new_id.clone(),
                blank: false,
                parent_session_id: Some(id.into()),
                origin: Some("fork".into()),
                cwd: Some(ws_root.display().to_string()),
                agent_preset: None,
            })
            .unwrap_or(Value::Null),
        ));
        Ok(new_id)
    }

    /// 归档:移入 .archive/(清单即不可见;恢复 = 移回)
    pub fn archive_session(&self, id: &str) -> Result<(), RpcError> {
        let slots = self.sessions.read_recover();
        if let Some(slot) = slots.get(id) {
            if slot.running.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(RpcError::bad_request("会话运行中,请先停止"));
            }
            drop(slots);
            self.sessions.write_recover().remove(id);
        }
        let src = self.slot_path(id);
        if !src.exists() {
            return Err(RpcError::session_not_found(id));
        }
        let (ws_root, stem) = self.resolve_session(id);
        let dir = self
            .sessions_root
            .join(project_key(&ws_root.display().to_string()))
            .join(".archive")
            .join(&stem);
        std::fs::create_dir_all(&dir)
            .map_err(|e| RpcError::internal(format!("归档目录创建失败:{e}")))?;
        std::fs::rename(&src, dir.join(src.file_name().unwrap_or_default()))
            .map_err(|e| RpcError::internal(format!("归档移动失败:{e}")))?;
        let _ = self
            .host
            .send(frame("host/session-removed", json!({ "sessionId": id })));
        Ok(())
    }

    /// 删除会话(永久移除日志文件;运行中拒绝。归档是移动到 .archive,
    /// 删除是不可恢复的清理)
    pub fn delete_session(&self, id: &str) -> Result<(), RpcError> {
        // 子代理会话级联删除(生命周期从属父会话;fork 分叉后代是独立
        // 产物,不级联)。子先行:任一失败(如运行中)整体拒绝,父不动
        let children: Vec<String> = self
            .list_sessions()
            .into_iter()
            .filter(|s| {
                s.origin.as_deref() == Some("subagent")
                    && s.parent_session_id.as_deref() == Some(id)
            })
            .map(|s| s.session_id)
            .collect();
        for child in &children {
            self.delete_session(child)?;
        }
        let slots = self.sessions.read_recover();
        if let Some(slot) = slots.get(id) {
            if slot.running.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(RpcError::bad_request("会话运行中,请先停止"));
            }
            drop(slots);
            self.sessions.write_recover().remove(id);
        }
        let src = self.slot_path(id);
        if !src.exists() {
            return Err(RpcError::session_not_found(id));
        }
        std::fs::remove_file(&src).map_err(|e| RpcError::internal(format!("会话删除失败:{e}")))?;
        // 会话目录随日志一并移除(目录内仅日志;附件/任务输出均外置)。
        // remove_dir 对非空目录无害失败,意外残留可见不静默吞
        if let Some(dir) = src.parent() {
            let _ = std::fs::remove_dir(dir);
        }
        let _ = self
            .host
            .send(frame("host/session-removed", json!({ "sessionId": id })));
        Ok(())
    }

    // ── 归档管理面 ─────────────────────────────────────────────────
    // 归档 = <pkey>/<stem>/session.jsonl 移入 <pkey>/.archive/<stem>/
    // (archive_session 只移日志单文件,header.json 血缘留在原目录)。
    // 寻址用 <projectKey>/<stem> 双段:projectKey 恒以 `--` 开头(或恰为
    // root),与工作区名永不冲突,且不依赖 workspaces 表——孤儿归档
    // (工作区已移除)仍可定位与删除。

    /// 归档寻址解析:<projectKey>/<stem> → (项目目录, stem)。
    /// 恢复/删除的统一定位;孤儿归档的工作区可能已移除,不走 resolve_session
    fn resolve_archive(&self, archive_id: &str) -> Result<(PathBuf, String), RpcError> {
        let Some((pkey, stem)) = archive_id.split_once('/') else {
            return Err(RpcError::bad_request("归档标识缺少项目段"));
        };
        if pkey.is_empty() || stem.is_empty() || stem.contains('/') {
            return Err(RpcError::bad_request("归档标识格式非法"));
        }
        Ok((self.sessions_root.join(pkey), stem.to_string()))
    }

    /// projectKey → (工作区路径, 该项目下的原会话 id 前缀形态)。
    /// 孤儿归档(项目目录无对应工作区)= None:不可恢复但可删除
    fn workspace_of_project_key(&self, pkey: &str) -> Option<(PathBuf, String)> {
        let workspaces = self.workspaces.read_recover().clone();
        for ws in &workspaces {
            if project_key(&ws.display().to_string()) == pkey {
                // id 前缀形态与 list_sessions 同源:默认工作区(表首位)
                // 裸 stem,其余 "<ws 名>/<stem>"
                let default = self.default_workspace();
                let prefix = if ws == &default {
                    String::new()
                } else {
                    format!(
                        "{}/",
                        ws.file_name().and_then(|n| n.to_str()).unwrap_or_default()
                    )
                };
                return Some((ws.clone(), prefix));
            }
        }
        None
    }

    /// 归档清单:全项目 .archive 扫描(孤儿项目目录含在内——「全部删除」
    /// 才真正清得干净)。updated_at 倒序(与 list_sessions 同正典序;
    /// 字母序由客方视图层重排)
    pub fn list_archived_sessions(&self) -> Vec<ArchivedSessionSummary> {
        let mut items: Vec<ArchivedSessionSummary> = Vec::new();
        let entries = match std::fs::read_dir(&self.sessions_root) {
            Ok(e) => e,
            Err(_) => return items,
        };
        for pkey_dir in entries.flatten() {
            let pkey_path = pkey_dir.path();
            if !pkey_path.is_dir() {
                continue;
            }
            let Some(pkey) = pkey_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let pkey = pkey.to_string();
            let (ws, prefix) = match self.workspace_of_project_key(&pkey) {
                Some((ws, prefix)) => (
                    Some(
                        ws.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or_default()
                            .to_string(),
                    ),
                    prefix,
                ),
                // 孤儿项目目录:标题无从反查,裸 stem 进 titles 查询(自然 miss)
                None => (None, String::new()),
            };
            let archived = match std::fs::read_dir(pkey_path.join(".archive")) {
                Ok(e) => e,
                // 该项目无归档
                Err(_) => continue,
            };
            for entry in archived.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let Some(stem) = dir.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let log = dir.join("session.jsonl");
                if !log.exists() {
                    // 半残目录(日志缺席)不列
                    continue;
                }
                let updated_at = log
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let (blank, log_title, set_title) = self.cached_list_facts(&log);
                // 血缘在遗留原目录(archive 只移走了日志)
                let (parent_id, origin) = read_session_header(&pkey_path.join(stem));
                let orig_id = format!("{prefix}{stem}");
                let title = set_title
                    .or_else(|| self.titles.read_recover().get(&orig_id).cloned())
                    .or(log_title);
                let projections = title.map(|t| Projections {
                    as_of_seq: 0,
                    values: serde_json::json!({ "title": t }),
                });
                items.push(ArchivedSessionSummary {
                    session_id: orig_id,
                    archive_id: format!("{pkey}/{stem}"),
                    project_key: pkey.clone(),
                    workspace: ws.clone(),
                    updated_at,
                    blank,
                    parent_session_id: parent_id,
                    origin,
                    projections,
                });
            }
        }
        items.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        items
    }

    /// 取消归档:.archive/<stem>/session.jsonl 移回 <pkey>/<stem>/
    /// (镜像 archive_session 的单文件移动,header.json 本就留在原目录)。
    /// 原项目已移除 / 同名会话已在 → 拒绝;成功广播 host/session-added
    /// (客方侧栏经既有 Effect 链路自动归位)
    pub fn unarchive_session(&self, archive_id: &str) -> Result<(), RpcError> {
        let (pkey_dir, stem) = self.resolve_archive(archive_id)?;
        let src = pkey_dir.join(".archive").join(&stem).join("session.jsonl");
        if !src.exists() {
            return Err(RpcError::session_not_found(archive_id));
        }
        let Some((_, prefix)) = self.workspace_of_project_key(
            pkey_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        ) else {
            return Err(RpcError::bad_request("原项目已移除,请先重新添加该工作区"));
        };
        let dst_dir = pkey_dir.join(&stem);
        let dst = dst_dir.join("session.jsonl");
        // 冲突以文件为准:残留空目录/仅 header.json 是归档常态,不算冲突
        if dst.exists() {
            return Err(RpcError::bad_request("同名会话已存在"));
        }
        std::fs::create_dir_all(&dst_dir)
            .map_err(|e| RpcError::internal(format!("会话目录创建失败:{e}")))?;
        std::fs::rename(&src, &dst)
            .map_err(|e| RpcError::internal(format!("取消归档移动失败:{e}")))?;
        let _ = std::fs::remove_dir(src.parent().unwrap_or(Path::new(".")));
        let orig_id = format!("{prefix}{stem}");
        let _ = self
            .host
            .send(frame("host/session-added", json!({ "sessionId": orig_id })));
        Ok(())
    }

    /// 删除归档会话(递归删 .archive/<stem>/;归档无运行态,无运行中拒绝)。
    /// 镜像活动路径级联(delete_session 删父级联 subagent 子):同项目
    /// .archive 内遗留 header 指向本会话的子归档一并删——否则删父后子行
    /// 仍列在归档页、指向永不可达的父。级联判据是遗留 header.json,手工
    /// 清过原目录则无从判定,不级联(best-effort)。不广播:归档项对
    /// 活动清单不可见,清单刷新由发起方(设置页)自理
    pub fn delete_archived_session(&self, archive_id: &str) -> Result<(), RpcError> {
        let (pkey_dir, stem) = self.resolve_archive(archive_id)?;
        let archive_dir = pkey_dir.join(".archive");
        let dir = archive_dir.join(&stem);
        if !dir.join("session.jsonl").exists() {
            return Err(RpcError::session_not_found(archive_id));
        }
        // 先级联子归档:原会话 id 由项目工作区反查(孤儿归档无前缀形态,
        // 与其子归档的 parentSessionId 记录形态一致性无从保证,跳过级联)
        if let Some((_, prefix)) = self.workspace_of_project_key(
            pkey_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        ) {
            let orig_id = format!("{prefix}{stem}");
            if let Ok(siblings) = std::fs::read_dir(&archive_dir) {
                for sibling in siblings.flatten() {
                    let sib_path = sibling.path();
                    let sib_name = match sibling.file_name().into_string() {
                        Ok(n) => n,
                        Err(_) => continue,
                    };
                    if sib_name == stem || !sib_path.is_dir() {
                        continue;
                    }
                    let (parent, origin) = read_session_header(&pkey_dir.join(&sib_name));
                    if parent.as_deref() == Some(orig_id.as_str())
                        && origin.as_deref() == Some("subagent")
                    {
                        let _ = std::fs::remove_dir_all(sib_path);
                    }
                }
            }
        }
        std::fs::remove_dir_all(&dir)
            .map_err(|e| RpcError::internal(format!("归档删除失败:{e}")))?;
        let _ = std::fs::remove_dir(&archive_dir);
        Ok(())
    }

    /// 清空归档(None = 全部项目;Some = 单项目 projectKey)。
    /// 返回清除的会话数(桌面端「已删除 N 条」提示用)
    pub fn clear_archived_sessions(&self, project: Option<&str>) -> Result<u32, RpcError> {
        let roots: Vec<PathBuf> = match project {
            Some(pkey) => vec![self.sessions_root.join(pkey)],
            None => match std::fs::read_dir(&self.sessions_root) {
                Ok(entries) => entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect(),
                Err(_) => vec![],
            },
        };
        let mut cleared: u32 = 0;
        for root in roots {
            let archive_dir = root.join(".archive");
            let Ok(entries) = std::fs::read_dir(&archive_dir) else {
                // 该项目无归档,清 0 条不算错
                continue;
            };
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                std::fs::remove_dir_all(&dir)
                    .map_err(|e| RpcError::internal(format!("归档清理失败:{e}")))?;
                cleared += 1;
            }
            let _ = std::fs::remove_dir(&archive_dir);
        }
        Ok(cleared)
    }

    /// 附着(懒装配 + worker)。幂等:已附着直接返回。
    fn attach(self: &Arc<Self>, id: &str) -> Result<Arc<SessionSlot>, RpcError> {
        let path = self.slot_path(id);
        if !path.exists() {
            return Err(RpcError::session_not_found(id));
        }
        let slot = self.register_slot(id, path);
        if slot.inner.get().is_some() {
            return Ok(slot);
        }
        // 装配单飞:并发 attach 串行过窗口;闸后重查(等到的这轮直接
        // 复用前者成果)。热路径(inner 已设)不碰闸
        let _assembly_gate = slot.assembly.lock_recover();
        if slot.inner.get().is_some() {
            drop(_assembly_gate);
            return Ok(slot);
        }
        slot.assembly_started
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // 装配(同步;与 liuma chat 同配方;工作区/模型/preset/推理等级覆盖优先)
        let (ws_root, _) = self.resolve_session(id);
        let Route { provider, model } = self.resolve_route(id);
        debug!(
            "[liuma-core] attach {} provider={} model={} effort={:?}",
            id,
            provider.id,
            model,
            self.session_effort(id)
        );
        let self_arc = Arc::clone(self);
        // base_url/dialect 合并:liuma.toml 显式 > provider 设置层
        let cfg = self.ws_config(&ws_root);
        let resolved = Resolved::resolve(
            liuma_app::ResolveArgs {
                workspace: Some(ws_root.display().to_string()),
                session: Some(slot.path.display().to_string()),
                model: Some(model),
                preset: Some(self.session_preset(id)),
                reasoning_effort: self.session_effort(id),
                base_url: cfg.base_url.clone().or(Some(provider.base_url.clone())),
                dialect: cfg.dialect.clone().or(Some(provider.dialect.clone())),
                hosted_tools: Some(provider.hosted_tools.clone()),
                ..Default::default()
            },
            &ws_root.join("liuma.toml"),
        )
        // `{e:#}` = anyhow 全链:裸 `{e}` 只显最外层 context,
        // 会把真正的 OS 原因(如 Too many open files)吞掉,线上无法归因
        .map_err(|e| RpcError::internal(format!("session 装配失败:{e:#}")))?;
        let parts = liuma_app::prompt_parts(
            &resolved,
            liuma_app::mount::PromptConditions {
                subagent_background: true,
                job_notices: true,
            },
        );
        // AGENTS.md 基线不在此注入:per-step 指令重扫的 compose 首步发现
        // 日志无基线时自动整段载入,时序天然排在用户消息之后(pre-step
        // 语义);attach 时注入会插到用户消息之前,导致注入行
        // 被折叠组吞掉。
        let backend = liuma_app::open_backend(&resolved.session)
            .map_err(|e| RpcError::internal(format!("打开会话日志失败:{e:#}")))?;
        let log = {
            // attach 装配(建日志+装配持久化汇)与冷路径追加互斥
            // (见 AppendLocks):冷读尾→append 不得落进装配窗口
            let append_lock = self.append_locks.lock_for(id);
            let _guard = append_lock.lock_recover();
            let log = liuma_app::load_log(&resolved.session)
                .map_err(|e| RpcError::internal(format!("会话日志重载失败:{e:#}")))?;
            let log = Arc::new(Mutex::new(log));
            // 持久化汇 = 日志锁内定 seq 即写盘(单写权威;此后任何
            // log.append 都不允许再手动 backend.append,否则双写)
            log.lock_recover()
                .set_durability_sink(durability_sink(backend.clone()));
            log
        };
        // 冷加载修复:此刻 pump/driver 未 spawn,单写者;OnceLock 保证每
        // 会话每进程只跑一次。悬挂 tool/call(重启遗留)在此收口成
        // isError result + turn/end,桌面投影/轨迹/模型三层自然一致。
        // 修复门:驻留活着(live_children 已认领)的子会话跳过——文件
        // 只归驻留引擎写,attach 侧合成 = 双写(seq 冲突,装载治愈丢事件)
        if !self.live_children.lock_recover().contains(id) {
            repair_dangling_calls(&log);
            // job 生命周期补账:spawned 无后续 settled/lost = 上进程遗留,
            // 补 job/lost(事件时刻 = 终止的事实边界);活注册表在场的
            // id 跳过(detach 重挂形态任务还活着)
            self.mark_lost_jobs(&log);
        }
        let cancel = CancelToken::new();
        // 决策模型运行面(设置文件 decision 区启用才有;唯一配置面):
        // decide 工具挂载 + 哨兵/守卫/评审员场景共用一份端口与配置
        let decision_settings = self.settings.read().decision.to_settings();
        let decision_runtime =
            liuma_app::build_decision_port(&decision_settings).map(|port| DecisionRuntime {
                port,
                settings: Mutex::new(decision_settings),
            });
        let provider_info = self.route_info(id);
        // 会话血缘(slot.path = session.jsonl 文件;header 在其所在目录):
        // 子代理不挂 skill 工具、不注入目录/手势(child 装配不含
        // tool-skill;subagent 会话技能菜单为空)
        let slot_dir = slot.path.parent().unwrap_or(&slot.path).to_path_buf();
        let subagent_session = read_session_header(&slot_dir).1.as_deref() == Some("subagent");

        let (mut session, session_log) = if self.fake {
            let mut provider = FakeProvider::new();
            let drained: Vec<Vec<LlmEvent>> = self.fake_script.lock_recover().drain(..).collect();
            // 测试脚本未注入(fake_script 空)时按会话生成演示回声脚本——
            // 此前演示脚本一次性被首个附着会话整段消费,后续会话拿到空
            // 脚本 → 空响应 → UI 空助手行(实测)
            let script = if drained.is_empty() {
                demo_fake_segments()
            } else {
                drained
            };
            for segment in script {
                provider.then(segment);
            }
            let gate = InvariantGate::new(provider, log);
            let l = gate.log();
            // fake 工具面 = MCP 池(所有会话共享)+ skill 工具 + plan 工具
            // (非子代理;子会话不挂——与真实会话同门控,目录只在工具在场时
            // 发布)。fake 与真实同构:in-turn 评审(exit_plan_mode)在 fake
            // 会话同样可驱动。池/技能名空间互异,无重名冲突
            // 不变式:fake 工具集只含已知内置工具,重名失败不可能发生
            #[allow(clippy::expect_used)]
            let fake_tools = if subagent_session {
                ToolSet::new(vec![Box::new(self_arc.mcp_pool.clone())
                    as Box<dyn liuma_agent_loop::tools::ToolPortObj>])
            } else {
                let mut tool_list: Vec<Box<dyn liuma_agent_loop::tools::ToolPortObj>> = vec![
                    Box::new(self_arc.mcp_pool.clone())
                        as Box<dyn liuma_agent_loop::tools::ToolPortObj>,
                    Box::new(liuma_skill::SkillTool::new(
                        Arc::clone(&self_arc.skills),
                        ws_root.clone(),
                    )) as Box<dyn liuma_agent_loop::tools::ToolPortObj>,
                    Box::new(liuma_plan::PlanTool::new(
                        Arc::clone(&l),
                        Some(Arc::new(PlanReviewPortImpl(self_arc.clone()))),
                        id,
                    )) as Box<dyn liuma_agent_loop::tools::ToolPortObj>,
                ];
                // 测试缝注入的待测原生工具(取走制:一次 attach 一批)
                tool_list.extend(self_arc.fake_extra_tools.lock_recover().drain(..));
                ToolSet::new(tool_list)
            }
            .expect("fake 工具集装配失败");
            (
                AnySession::Fake(Session::new(
                    parts,
                    gate,
                    l.clone(),
                    fake_tools,
                    backend,
                    resolved.session.clone(),
                    cancel.clone(),
                )),
                l,
            )
        } else {
            // 真实模式凭据:凭据链(显式注入 > 设置 api_key > env: 引用 >
            // 默认环境变量名);缺席即拒绝——provider key 只在装配点解析,
            // 不缓存(设置页录入后下次装配即生效)
            let key = self.resolve_provider_key(&provider).ok_or_else(|| {
                RpcError::internal(format!(
                    "provider {} 凭据缺席:请在设置中配置 API key",
                    provider.id
                ))
            })?;
            let transport = liuma_app::build_raw_transport(
                &resolved,
                &key,
                Some(Arc::new(self.attachments.clone())),
            )
            .map_err(|e| RpcError::internal(format!("transport 构建失败:{e}")))?;
            let gate = InvariantGate::new(transport, log);
            let l = gate.log();
            // 动态权限源:工具每次执行 fold 共享日志取最后 sandbox/mode——
            // set_permission 落档即对下一次执行生效,无需重装配
            let mode_log = Arc::clone(&l);
            let mode_source: liuma_tools::ModeSource = Arc::new(move || {
                crate::permission::sandbox_mode_of_name(crate::permission::sandbox_mode_of(
                    &mode_log.lock_recover().iter().collect::<Vec<_>>(),
                ))
            });
            // MCP servers:宿主级端口池(设置保存即连接,所有会话共享一条
            // 连接)。attach 前同步一次,兜底恢复进程启动后尚未连接的存量
            // enabled 清单;池是动态聚合端口——连接就绪/工具代换带后,下一
            // turn specs 自然生效,会话无需重装配
            self_arc.sync_mcp_ports();
            let mut extra_tools: Vec<Box<dyn liuma_agent_loop::tools::ToolPortObj>> =
                vec![Box::new(self_arc.mcp_pool.clone())];
            // 技能:skill 工具(子代理会话不挂——见上 slot_dir 处注释;
            // fake 会话工具面固定 NoTools 不经此分支)
            if !subagent_session {
                extra_tools.push(Box::new(liuma_skill::SkillTool::new(
                    self_arc.skills.clone(),
                    ws_root.clone(),
                )));
            }
            let tools = liuma_app::build_tools(
                &resolved,
                &key,
                &l,
                &cancel,
                false,
                crate::permission::sandbox_mode_of(&l.lock_recover().iter().collect::<Vec<_>>()),
                Some(mode_source),
                Some({
                    let host = self_arc.clone();
                    Arc::new(ApprovalPortImpl {
                        host,
                        session_id: id.to_string(),
                    }) as Arc<dyn liuma_tools::ApprovalPort>
                }),
                Some(Arc::new(SessionQueryPortImpl(self_arc.clone()))),
                Some(Arc::new(AskQuestionPortImpl(self_arc.clone()))),
                // 决策模型挂载面(设置文件启用才有;decide 挂载依据)
                decision_runtime.as_ref().map(|r| liuma_app::DecisionMount {
                    port: Arc::clone(&r.port),
                    model: r.settings.lock_recover().model.clone(),
                }),
                Some(Arc::new(PlanReviewPortImpl(self_arc.clone()))),
                Some(Arc::new(SessionFactoryImpl(self_arc.clone()))),
                Some(Arc::new(SettlementNoticeImpl(self_arc.clone()))),
                Some(Arc::new(AddressingPortImpl(self_arc.clone()))),
                Some(id),
                Some(Arc::new(liuma_tools::subagent::SubagentBridge {
                    jobs: {
                        let host = self_arc.clone() as Arc<AppHost>;
                        Arc::new(
                            move |pid: &str, reg: liuma_tools::subagent::SubagentRegistry| {
                                AppHost::bind_jobs(&host, pid, reg);
                            },
                        )
                    },
                    events: {
                        let host = self_arc.clone() as Arc<AppHost>;
                        Arc::new(move |sid: &str, ev: &EventEnvelope| {
                            host.relay_subagent_event(sid, ev);
                        })
                    },
                    shell_jobs: {
                        let host = self_arc.clone() as Arc<AppHost>;
                        Arc::new(move |pid: &str, reg: liuma_tools::JobsRegistry| {
                            AppHost::bind_shell_jobs(&host, pid, reg);
                        })
                    },
                    // 宿主级唯一注册表:父与子代理的 bash/jobs 工具共享,
                    // 记录带 owner——子代理后台任务由此接入宿主帧桥
                    jobs_registry: self_arc.jobs.clone(),
                })),
                extra_tools,
            )
            .map_err(|e| RpcError::internal(format!("工具组装失败:{e}")))?;
            (
                AnySession::Real(Session::new(
                    parts,
                    gate,
                    l.clone(),
                    tools,
                    backend,
                    resolved.session.clone(),
                    cancel.clone(),
                )),
                l,
            )
        };

        // 队列重放 + 驱动通道 + 唤醒(泵/驱动双任务拆分)。
        // durable 队列:折叠 splice 事件重建未消费条目——重启不丢排队消息
        session.set_context_window(self.session_context_window(id));
        let (pending, steer_items) = {
            // 恢复式取锁:中毒也取回原值回放(此前 map_err 让附着以
            // 「log 锁中毒」失败)
            let l = session_log.lock_recover();
            replay_inbox(&l)
        };
        let steer_buf = Arc::new(Mutex::new(steer_items));
        session.set_steer_buf(Arc::clone(&steer_buf));
        // 离线收件箱转存(仅主会话;subagent-origin 的收件箱由驻留循环
        // 冲账,且受 driver 认领门挡):未消费 pending 逐条转 steer,
        // source 补 inboxId——turn 收尾时据此落 consumed(输入落档后
        // 紧跟;崩溃窗口 = 重投一次,at-least-once)
        let mut inbox_replayed = 0usize;
        if !subagent_session {
            let inbox: Vec<(String, String, Option<Value>)> = {
                let l = session_log.lock_recover();
                liuma_tools::subagent::extract_inbox_pending(&l)
            };
            for (pid, text, source) in inbox {
                let mut src = source
                    .filter(|v| v.is_object())
                    .unwrap_or_else(|| json!({}));
                src["inboxId"] = json!(pid);
                steer_buf.lock_recover().push_back(SteerInput {
                    id: format!("steer-{pid}"),
                    text,
                    images: Vec::new(),
                    files: Vec::new(),
                    source: Some(src),
                });
                inbox_replayed += 1;
            }
        }
        let qs = Arc::new(Mutex::new(QueueState {
            pending,
            steer: steer_buf,
            running: false,
        }));
        let wake = Arc::new(Notify::new());
        // 收件箱转存条目需要显式唤醒(driver 在 wake/driver_cmd 上等待,
        // 装配期无其他触发源)
        if inbox_replayed > 0 {
            wake.notify_one();
        }
        let (queue_tx, queue_rx) = mpsc::unbounded_channel::<Job>();
        let (driver_cmd, driver_rx) = mpsc::unbounded_channel::<DriverCmd>();
        let inner = SlotInner {
            queue_tx,
            driver_cmd,
            wake,
            qs,
            cancel: cancel.clone(),
            log: session_log,
            traj: Arc::new(Mutex::new(crate::trajectory::TrajectoryFolder::new())),
            closed: std::sync::atomic::AtomicBool::new(false),
            decision: decision_runtime,
            live: Mutex::new(LiveStats::default()),
        };
        let assembly_won = slot.inner.set(inner).is_ok();
        // 装配窗关闭:守卫先于 slot 的移动放闸(此后 broadcast/spawn
        // 无需在闸内)
        drop(_assembly_gate);
        if !assembly_won {
            return Ok(slot); // 并发装配:另一线程赢了,worker 已由它起
        }

        // 附着广播:subscribed(此后事件实时下发)
        let last_seq = slot
            .inner
            .get()
            .map(|i| i.log.lock_recover().high_water())
            .unwrap_or(0);
        let _ = self.mux.send(frame(
            "session/subscribed",
            serde_json::to_value(SubscribedFrame {
                session_id: id.into(),
                last_seq,
            })
            .unwrap_or(Value::Null),
        ));
        // 队列基线(subscribed 之后同一流;空队列不发,客户端 reset 清旧代)
        let inner0 = slot.inner()?;
        if !queue_items(inner0).is_empty() {
            let _ = self.mux.send(queue_frame(id, inner0));
        }
        // jobs 基线 = 纯活体快照:注册表不跨进程存活,重启后任务条为空
        // (历史任务只留在日志事件里,面板不重放);活体源未绑定则不发帧
        if let Some(attach_jobs) = self.jobs_snapshot(id)
            && !attach_jobs.is_empty()
        {
            let _ = self.mux.send(frame(
                "session/jobs",
                json!({ "sessionId": id, "jobs": attach_jobs }),
            ));
        }
        // 轨迹暖机:装配即把既有日志喂入驻留折叠器(此后驱动 sink 直播
        // 增量;漏喂由 RPC 读快照前的兜底 sync 自愈)
        sync_trajectory_from_log(id, &inner0.log, &inner0.traj, &self.mux);

        tokio::spawn(pump_loop(Arc::downgrade(self), slot.clone(), queue_rx));
        tokio::spawn(driver_loop(
            Arc::downgrade(self),
            slot.clone(),
            session,
            driver_rx,
            provider_info,
        ));
        Ok(slot)
    }

    /// 全库检索:懒建索引 + 各会话增量同步(冷/热同一条重放
    /// 路径)→ 全文命中(按会话/seq 升序)。结果含定位锚(台账跳转用)。
    /// 多词 = OR(turso MATCH 语义);单字/前缀语法不命中(ngram 限制,
    /// 见 liuma-host search 模块头)
    pub async fn search_sessions(
        &self,
        query: &str,
        limit: usize,
        session: Option<&str>,
    ) -> Result<Value, RpcError> {
        // FTS 索引损坏(turso 的 Corrupt 家族,含旧版建库/外来毒行/
        // 段数据缺失)一律删库重建一次:索引是纯派生物(事实源 = 各会话
        // JSONL),重建零损失;再败则原样上抛,不循环
        match self.search_sessions_inner(query, limit, session).await {
            Ok(v) => Ok(v),
            Err(e) if is_fts_corrupt(&e.message) => {
                self.reset_search_index().await;
                self.search_sessions_inner(query, limit, session).await
            }
            Err(e) => Err(e),
        }
    }

    /// 丢弃索引连接并删除索引库三件套,下次检索懒重建
    async fn reset_search_index(&self) {
        *self.search.lock().await = None;
        let path = self.sessions_root.join("search.db");
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    async fn search_sessions_inner(
        &self,
        query: &str,
        limit: usize,
        session: Option<&str>,
    ) -> Result<Value, RpcError> {
        use liuma_host::search::SearchIndex;
        let mut guard = self.search.lock().await;
        if guard.is_none() {
            let path = self.sessions_root.join("search.db");
            *guard = Some(
                SearchIndex::open(path.to_str().unwrap_or_default())
                    .await
                    .map_err(|e| RpcError::internal(format!("检索索引打开失败:{e}")))?,
            );
        }
        // 不变式:同一写临界区内刚插入并写出,索引必已就位
        #[allow(clippy::expect_used)]
        let index = guard.as_ref().expect("刚建");
        // 全量会话增量同步(list_sessions 已按工作区序产出)
        let live: std::collections::HashSet<String> = self
            .list_sessions()
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        for sid in &live {
            let path = self.slot_path(sid);
            index
                .sync_session(sid, &path)
                .await
                .map_err(|e| RpcError::internal(format!("索引同步失败:{e}")))?;
        }
        // 对账清理:索引中存在、磁盘已不存在的会话(删除不经索引路径,
        // 历史脏数据一并自愈)——否则搜索持续冒出已删会话
        for sid in index
            .sessions()
            .await
            .map_err(|e| RpcError::internal(format!("索引同步失败:{e}")))?
        {
            if !live.contains(&sid) {
                index
                    .remove_session(&sid)
                    .await
                    .map_err(|e| RpcError::internal(format!("索引清理失败:{e}")))?;
            }
        }
        let mut hits = index
            .search(query, limit)
            .await
            .map_err(|e| RpcError::internal(format!("检索失败:{e}")))?;
        if let Some(sid) = session {
            hits.retain(|h| h.session == sid);
        }
        let items: Vec<Value> = hits
            .iter()
            .map(|h| {
                json!({
                    "sessionId": h.session,
                    "seq": h.seq,
                    "kind": h.kind,
                    "content": h.content,
                })
            })
            .collect();
        Ok(json!({ "query": query, "hits": items }))
    }

    /// 最近 goal/state 快照(缺席 = 空表)
    fn goal_current(&self, id: &str) -> Vec<liuma_session::GoalItem> {
        self.session_log(id)
            .ok()
            .and_then(|events| {
                events
                    .iter()
                    .rev()
                    .find(|ev| ev.r#type == "goal/state")
                    .and_then(|ev| {
                        ev.data["goals"].as_array().map(|items| {
                            items
                                .iter()
                                .filter_map(|g| {
                                    Some(liuma_session::GoalItem {
                                        id: g["id"].as_u64()?,
                                        text: g["text"].as_str()?.to_string(),
                                        done: g["done"].as_bool().unwrap_or(false),
                                        paused: g["paused"].as_bool().unwrap_or(false),
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                    })
            })
            .unwrap_or_default()
    }

    /// 落一份新 goal/state 快照(附着 = 活日志+backend;冷 = 文件追加;
    /// 与 splice 同为日志第二写入路径,append 在日志互斥下安全)
    fn goal_commit(&self, id: &str, goals: &[liuma_session::GoalItem]) -> Result<(), RpcError> {
        let items: Vec<Value> = goals
            .iter()
            .map(|g| json!({ "id": g.id, "text": g.text, "done": g.done, "paused": g.paused }))
            .collect();
        let ev = EventEnvelope::new("goal/state", now_ms() as i64, json!({ "goals": items }));
        if let Some(slot) = self.get_slot(id)
            && let Some(inner) = slot.inner.get()
        {
            if let Err(e) = inner.log.lock_recover().append(ev) {
                return Err(RpcError::internal(format!("goal 落档失败:{e}")));
            }
            // UI 经 goal_state 拉取(goal/state 不在 translate 客方词汇内,
            // 不做事件帧直播)
            return Ok(());
        }
        // 冷会话:文件追加(JsonlBackend append 模式)。持会话追加锁:
        // 尾读→append 与 attach 装配(持久化汇)/其它冷路径互斥,防
        // seq 分配交错(见 AppendLocks)
        let path = self.slot_path(id);
        let append_lock = self.append_locks.lock_for(id);
        let _guard = append_lock.lock_recover();
        let backend = liuma_app::open_backend(&path.display().to_string())
            .map_err(|e| RpcError::internal(format!("goal 落盘失败:{e}")))?;
        // seq = 文件尾 seq + 1(load 全量只为尾序——冷路径频次低,可接受)
        let last_seq = liuma_app::load_log(&path.display().to_string())
            .map_err(|e| RpcError::internal(format!("goal 落盘失败:{e}")))?
            .iter()
            .next_back()
            .map(|e| e.seq)
            .unwrap_or(0);
        let mut ev = ev;
        ev.seq = last_seq + 1;
        backend
            .append(&ev)
            .map_err(|e| RpcError::internal(format!("goal 落盘失败:{e}")))?;
        Ok(())
    }

    /// goal 只读面(goal/state 的 active/revision 投影)
    pub fn goal_state(&self, id: &str) -> Result<Value, RpcError> {
        if !self.slot_path(id).exists() {
            return Err(RpcError::session_not_found(id));
        }
        let goals = self.goal_current(id);
        Ok(json!({ "sessionId": id, "goals": goals }))
    }

    /// goal.create(六 RPC 之一)
    pub fn goal_create(&self, id: &str, text: &str) -> Result<Value, RpcError> {
        let mut goals = self.goal_current(id);
        if goals.is_empty() && !self.slot_path(id).exists() {
            return Err(RpcError::session_not_found(id));
        }
        let next_id = goals.iter().map(|g| g.id).max().unwrap_or(0) + 1;
        goals.push(liuma_session::GoalItem {
            id: next_id,
            text: text.to_string(),
            done: false,
            paused: false,
        });
        self.goal_commit(id, &goals)?;
        Ok(json!({ "id": next_id }))
    }

    /// goal.edit
    pub fn goal_edit(&self, id: &str, goal_id: u64, text: &str) -> Result<(), RpcError> {
        let mut goals = self.goal_current(id);
        let Some(g) = goals.iter_mut().find(|g| g.id == goal_id) else {
            return Err(RpcError::bad_request("目标不存在"));
        };
        g.text = text.to_string();
        self.goal_commit(id, &goals)
    }

    /// goal.complete
    pub fn goal_complete(&self, id: &str, goal_id: u64) -> Result<(), RpcError> {
        let mut goals = self.goal_current(id);
        let Some(g) = goals.iter_mut().find(|g| g.id == goal_id) else {
            return Err(RpcError::bad_request("目标不存在"));
        };
        g.done = true;
        self.goal_commit(id, &goals)
    }

    /// goal.clear(清空目标表)
    pub fn goal_clear(&self, id: &str) -> Result<(), RpcError> {
        self.goal_commit(id, &[])
    }

    /// goal.pause / goal.resume
    pub fn goal_set_paused(&self, id: &str, goal_id: u64, paused: bool) -> Result<(), RpcError> {
        let mut goals = self.goal_current(id);
        let Some(g) = goals.iter_mut().find(|g| g.id == goal_id) else {
            return Err(RpcError::bad_request("目标不存在"));
        };
        g.paused = paused;
        self.goal_commit(id, &goals)
    }

    /// 会话血缘(session_trace):父链(沿各日志 session/forked)
    /// + 直接后代(扫全库 forked)。返回 id 与父 id(标题由调用层补)
    pub fn session_trace(&self, id: &str) -> Result<Value, RpcError> {
        if !self.slot_path(id).exists() {
            return Err(RpcError::session_not_found(id));
        }
        let fork_parent = |sid: &str| -> Option<String> {
            let log = liuma_app::load_log(&self.slot_path(sid).display().to_string()).ok()?;
            log.iter()
                .rev()
                .find(|ev| ev.r#type == "session/forked")
                .and_then(|ev| ev.data["parent"].as_str().map(String::from))
        };
        // 祖先链(沿 forked 上溯)
        let mut ancestors = vec![];
        let mut cur = id.to_string();
        while let Some(parent) = fork_parent(&cur) {
            if ancestors.contains(&parent) || parent == id {
                break; // 环防御(理论不可达)
            }
            ancestors.push(parent.clone());
            cur = parent;
        }
        // 直接后代:扫全库各会话的 forked parent
        let children: Vec<String> = self
            .list_sessions()
            .into_iter()
            .filter(|s| s.session_id != id)
            .filter(|s| fork_parent(&s.session_id).as_deref() == Some(id))
            .map(|s| s.session_id)
            .collect();
        Ok(json!({ "session": id, "ancestors": ancestors, "children": children }))
    }

    /// 单事件全文 + 邻居摘要(session_event_read;冷/热同一
    /// session_log——附着态取活日志快照,冷会话文件重放)
    pub fn event_read(
        &self,
        id: &str,
        seq: u64,
        before: usize,
        after: usize,
    ) -> Result<Value, RpcError> {
        self.with_session_log(id, |log| {
            // seq 即逻辑下标(append 强制连续):get O(1) 定位,免线性找位
            let Some(ev) = log.get(seq) else {
                return Err(RpcError::bad_request("事件不存在(seq 越界)"));
            };
            let summarize = |e: &EventEnvelope| json!({ "seq": e.seq, "type": e.r#type });
            let lo = seq.saturating_sub(before as u64).max(1);
            let before_events: Vec<Value> = (lo..seq)
                .filter_map(|s| log.get(s))
                .map(|e| summarize(&e))
                .collect();
            let after_events: Vec<Value> = ((seq + 1)..=(seq + after as u64))
                .filter_map(|s| log.get(s))
                .map(|e| summarize(&e))
                .collect();
            Ok(json!({
                "session": id,
                "event": { "seq": ev.seq, "type": ev.r#type, "data": ev.data },
                "before": before_events,
                "after": after_events,
            }))
        })
    }

    /// 单事件溯源(session_event_trace):归因链(sourceEventSeqs)
    /// + 事件基础面
    pub fn event_trace(&self, id: &str, seq: u64) -> Result<Value, RpcError> {
        self.with_session_log(id, |log| {
            let Some(ev) = log.get(seq) else {
                return Err(RpcError::bad_request("事件不存在(seq 越界)"));
            };
            let sources: Vec<Value> = ev
                .source_event_seqs
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .filter_map(|sseq| {
                    log.get(*sseq)
                        .map(|e| json!({ "seq": e.seq, "type": e.r#type }))
                })
                .collect();
            Ok(json!({
                "session": id,
                "seq": ev.seq,
                "type": ev.r#type,
                "sourceEventSeqs": ev.source_event_seqs.clone().unwrap_or_default(),
                "sources": sources,
            }))
        })
    }

    /// 会话轮次锚点全量索引:扫日志提取 user/message(真实用户,排除
    /// 注入上下文)的 (seq, 首行摘要)——左侧锚点栏显示**全量轮次**,
    /// 与聊天列表的分页进度无关。附着为懒加载,内存日志锁内直扫(大会话
    /// 一次 O(n),调用方走后台线程;借用扫描,不克隆日志快照)。轻量只读方法,同步返回。
    pub fn session_anchor_index(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Result<Vec<(u64, String)>, RpcError> {
        let slot = self.attach(session_id)?;
        let inner = slot.inner()?;
        let l = inner.log.lock_recover();
        let mut out = Vec::new();
        // 借用式流扫(零物化):输出仅锚点对
        l.for_each(|ev| {
            if ev.r#type != "user/message" {
                return;
            }
            // 注入上下文(source.kind != user)不是轮次开始,不算锚点
            if ev.data["source"]["kind"]
                .as_str()
                .is_some_and(|k| k != "user")
            {
                return;
            }
            let text = ev.data["content"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| {
                    ev.data["content"]
                        .as_array()
                        .map(|blocks| {
                            blocks
                                .iter()
                                .filter(|b| b["type"].as_str() == Some("text"))
                                .filter_map(|b| b["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("")
                        })
                        .unwrap_or_default()
                });
            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            out.push((ev.seq, collapsed));
        });
        Ok(out)
    }

    /// session.history:附着(懒;装配不上则退回盘上日志)→ 锁内窗口
    /// 定位 + 窗口翻译(零克隆)
    pub async fn history(
        self: &Arc<Self>,
        session_id: &str,
        before_seq: Option<u64>,
        max_messages: usize,
    ) -> Result<HistoryValue, RpcError> {
        let log = self.history_log(session_id)?;
        // 模型/标题解析先于日志锁:二者现走日志 fold(session_route/
        // title/set),临界区内再入同锁 = 自锁( Mutex 不可重入)
        let route = self.route_info(session_id);
        let event_title = self.session_title(session_id);
        // 锁内零物化:边界定位走打包日志原生 page_cut(O(记录数) 零展开),
        // 窗口翻译走 for_each 借用单遍(prime 前缀 + 译窗口)——此前
        // 「整表 owned 展开 + 切片窗口」在 46 万事件会话上是每次请求
        // ~379MB 的瞬时分配。临界区无 await。
        let l = log.lock_recover();
        let cut = l.page_cut(before_seq, max_messages);
        let events: Vec<HistoryEntry> =
            crate::translate::translate_window_log(&route, &l, cut, before_seq)
                .into_iter()
                .map(|event| HistoryEntry { event, view: None })
                .collect();
        let high_water = l.high_water();
        // title 仅真实存在时下发(None = 无标题,客户端回落占位):
        // title/set 事件/遗留 rename > 日志侧首条投影(首条 user/message
        // 恒在头部,取有界前缀避免无用户消息会话的全表扫)
        let title =
            event_title.or_else(|| title_of(&l.iter().take(16).collect::<Vec<EventEnvelope>>()));
        Ok(HistoryValue {
            has_more: cut > 0,
            cut,
            projections: title.map(|t| Projections {
                as_of_seq: if high_water == 0 {
                    -1
                } else {
                    high_water as i64
                },
                values: json!({ "title": t }),
            }),
            events,
        })
    }

    /// 历史读取用的日志:附着成功取槽内日志;装配不上(凭据缺席、传输
    /// 组装失败……)则退回读盘上的日志。读历史不需要模型——装配失败
    /// 不该把「看旧消息」一起拖死(引导未完成时桌面端每次启动都会读
    /// 首个会话,聊天区因此常驻一条「历史加载失败」,而引导模态说的
    /// 就是同一件事)。会话不存在照旧报错(没有可退的盘上日志);盘上
    /// 日志也读不出,报的是装配的错(根因在前)。退回只管读:写路径经
    /// [`AppHost::attach`] 照旧被拒
    fn history_log(self: &Arc<Self>, id: &str) -> Result<Arc<Mutex<EventLog>>, RpcError> {
        let attach_err = match self
            .attach(id)
            .and_then(|slot| Ok(slot.inner()?.log.clone()))
        {
            Ok(log) => return Ok(log),
            Err(e) => e,
        };
        let path = self.slot_path(id);
        if !path.exists() {
            return Err(attach_err);
        }
        // 冷读与冷路径追加互斥(同 attach 的装配窗口,见 AppendLocks)
        let append_lock = self.append_locks.lock_for(id);
        let _guard = append_lock.lock_recover();
        liuma_app::load_log(&path.display().to_string())
            .map(|log| Arc::new(Mutex::new(log)))
            .map_err(|_| attach_err)
    }

    /// session.export:导出原始会话日志(JSONL 文本;
    /// 事实流原样,不翻译不投影)
    pub fn export_session_log(&self, session_id: &str) -> Result<String, RpcError> {
        let path = self.slot_path(session_id);
        if !path.exists() {
            return Err(RpcError::session_not_found(session_id));
        }
        std::fs::read_to_string(&path)
            .map_err(|e| RpcError::internal(format!("会话日志读取失败:{e}")))
    }

    /// /export:会话 ZIP —— 根 session.jsonl + fork 后代按血缘序
    /// (`descendants/<安全id>/session.jsonl`)。返回 ZIP 字节,落盘路径由调用层定
    pub fn export_session_zip(
        &self,
        session_id: &str,
        include_descendants: bool,
    ) -> Result<Vec<u8>, RpcError> {
        use std::io::Write as _;
        let root_path = self.slot_path(session_id);
        if !root_path.exists() {
            return Err(RpcError::session_not_found(session_id));
        }
        let root = std::fs::read_to_string(&root_path)
            .map_err(|e| RpcError::internal(format!("会话日志读取失败:{e}")))?;
        let safe = |id: &str| {
            id.replace(
                |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_',
                "_",
            )
        };

        let mut artifacts: Vec<String> = vec![root.clone()];
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("session.jsonl", options)
            .map_err(|e| RpcError::internal(format!("zip 写入失败:{e}")))?;
        zip.write_all(root.as_bytes())
            .map_err(|e| RpcError::internal(format!("zip 写入失败:{e}")))?;

        if include_descendants {
            for sid in self.descendant_ids(session_id) {
                let text = std::fs::read_to_string(self.slot_path(&sid))
                    .map_err(|e| RpcError::internal(format!("后代日志读取失败:{e}")))?;
                zip.start_file(format!("descendants/{}/session.jsonl", safe(&sid)), options)
                    .map_err(|e| RpcError::internal(format!("zip 写入失败:{e}")))?;
                zip.write_all(text.as_bytes())
                    .map_err(|e| RpcError::internal(format!("zip 写入失败:{e}")))?;
                artifacts.push(text);
            }
        }

        // 媒体条目:内容寻址去重,路径 =
        // media/<attachmentId>.<ext>;对象缺席跳过(不阻断文本导出)
        let mut refs: Vec<liuma_attachment::ImageAttachmentRef> = Vec::new();
        for text in &artifacts {
            collect_image_refs(text, &mut refs);
        }
        for r in refs {
            let Ok(bytes) = self.attachments.read_image(&r.attachment_id) else {
                continue;
            };
            let path = format!("media/{}.{}", r.attachment_id, r.media_type.extension());
            zip.start_file(path, options)
                .map_err(|e| RpcError::internal(format!("zip 写入失败:{e}")))?;
            zip.write_all(&bytes)
                .map_err(|e| RpcError::internal(format!("zip 写入失败:{e}")))?;
        }

        let bytes = zip
            .finish()
            .map_err(|e| RpcError::internal(format!("zip 收尾失败:{e}")))?
            .into_inner();
        Ok(bytes)
    }

    /// fork 后代清单(递归扫全库 forked 血缘,与 session_trace 同源;
    /// 序 = 每层 list_sessions 枚举 + 下钻)
    fn descendant_ids(&self, root: &str) -> Vec<String> {
        let fork_parent = |sid: &str| -> Option<String> {
            let log = liuma_app::load_log(&self.slot_path(sid).display().to_string()).ok()?;
            log.iter()
                .rev()
                .find(|ev| ev.r#type == "session/forked")
                .and_then(|ev| ev.data["parent"].as_str().map(String::from))
        };
        fn walk(
            host: &AppHost,
            fork_parent: &dyn Fn(&str) -> Option<String>,
            id: &str,
            out: &mut Vec<String>,
        ) {
            for s in host.list_sessions() {
                if fork_parent(&s.session_id).as_deref() == Some(id) && !out.contains(&s.session_id)
                {
                    out.push(s.session_id.clone());
                    walk(host, fork_parent, &s.session_id, out);
                }
            }
        }
        let mut out = vec![];
        walk(self, &fork_parent, root, &mut out);
        out
    }

    /// 会话导出为 markdown(人类可读):消息流 + 工具卡摘要行 +
    /// 后代会话按血缘序嵌成小节(单文件独立阅读)
    pub fn export_session_markdown(
        &self,
        session_id: &str,
        include_descendants: bool,
    ) -> Result<String, RpcError> {
        let root = self.export_session_log(session_id)?;
        let mut out = format!("# Session {session_id}\n\n");
        out.push_str(&crate::export::stream_markdown(&root));
        if include_descendants {
            for sid in self.descendant_ids(session_id) {
                let Ok(text) = self.export_session_log(&sid) else {
                    continue;
                };
                out.push_str(&format!("\n---\n\n## Descendant: {sid}\n\n"));
                out.push_str(&crate::export::stream_markdown(&text));
            }
        }
        Ok(out)
    }

    /// 图片准入限制(客户端前置检查与错误文案共用)
    pub fn image_limits(&self) -> &liuma_attachment::ImageAttachmentLimits {
        self.attachments.limits()
    }

    /// 消息反馈 list(某 session 全部)
    pub fn message_feedback_list(&self, session_id: &str) -> Vec<MessageFeedbackItem> {
        self.feedback.list(session_id)
    }

    /// 消息反馈 put(新增/更新;if_version CAS)
    pub fn message_feedback_put(
        &self,
        session_id: &str,
        message_id: &str,
        rating: &str,
        note: Option<&str>,
        if_version: Option<&str>,
    ) -> Result<MessageFeedbackItem, RpcError> {
        self.feedback
            .put(session_id, message_id, rating, note, if_version)
            .map_err(|e| RpcError {
                code: "version-conflict".into(),
                message: e,
                details: Value::Null,
            })
    }

    /// 消息反馈 delete(if_version CAS)
    pub fn message_feedback_delete(
        &self,
        session_id: &str,
        message_id: &str,
        if_version: &str,
    ) -> Result<MessageFeedbackItem, RpcError> {
        self.feedback
            .delete(session_id, message_id, if_version)
            .map_err(|e| RpcError {
                code: "version-conflict".into(),
                message: e,
                details: Value::Null,
            })
    }

    /// 命令目录(host 注册表;桌面命令菜单拉取渲染)
    pub fn command_list(&self) -> Vec<CommandDescriptor> {
        builtin_commands()
    }

    /// session.skills:当前会话可见技能(仅 user-invocable;桌面 `/` 菜单
    /// 「技能」节数据源)。子代理会话返回空。描述为 frontmatter 原文——截断/归一是目录渲染帧的事,
    /// 菜单侧交给 UI truncate。
    pub fn session_skills(&self, session_id: &str) -> Result<Vec<Value>, RpcError> {
        let path = self.slot_path(session_id);
        if !path.exists() {
            return Err(RpcError::session_not_found(session_id));
        }
        // header 存会话目录(slot_path 是日志文件路径)
        let slot_dir = path.parent().unwrap_or(&path).to_path_buf();
        if read_session_header(&slot_dir).1.as_deref() == Some("subagent") {
            return Ok(Vec::new());
        }
        let (ws_root, _) = self.resolve_session(session_id);
        Ok(self
            .skills
            .list(&ws_root)
            .into_iter()
            .filter(|s| s.user_invocable)
            .map(|s| {
                json!({
                    "name": s.name,
                    "description": s.description,
                    "modelInvocable": s.model_invocable,
                })
            })
            .collect())
    }

    /// 技能服务用户根覆写(测试隔离:布局/注入测试注入临时 home,
    /// 生产恒真实 ~/.agents)。透传给共享 SkillService。
    pub fn set_skill_user_home(&self, home: Option<PathBuf>) {
        self.skills.set_user_home(home);
    }

    /// ask_user_question 提问——落档(ask/requested)+ 落 pending
    /// (question/requested 帧)后按 `timeout_sec` 等待:超时前应答 →
    /// 工具结果 JSON(`{"answers":[...]}`);超时 → `{"pending":true, callId,
    /// message}` 且 pending 变形 Continued(迟到应答走 steer);取消/中断 →
    /// Err(点名文案)。模型在同一 tool-call 拿到结果。
    pub async fn ask_questions(
        self: &Arc<Self>,
        session_id: &str,
        call_id: &str,
        questions: &[liuma_tools::QuestionItem],
        timeout_sec: i64,
    ) -> Result<String, String> {
        let provider_info = self.route_info(session_id);
        let log = {
            // attach 幂等(单飞闸):turn 内调用 = 热路径直返;夹具直呼则
            // 按需装配。问询要落档,必须先有日志面
            let slot = self
                .attach(session_id)
                .map_err(|e| format!("问答:会话不可用:{}", e.message))?;
            let Ok(inner) = slot.inner() else {
                return Err("问答:会话未完成装配".into());
            };
            Arc::clone(&inner.log)
        };
        let rpc_id = Uuid::now_v7().to_string();
        let call_key = (!call_id.is_empty()).then_some(call_id);
        // ask/requested 先落档(桌面行状态机与冷恢复 re-ask 的事实源);
        // 落档失败不放问(审计原子性,同 plan/submitted)
        let req_seq = splice_event(
            &log,
            liuma_tools::ask_question::ask_requested_envelope(
                &rpc_id,
                call_key,
                questions,
                timeout_sec,
                now_ms() as i64,
            ),
        )
        .ok_or_else(|| "问答:请求落档失败".to_string())?;
        broadcast_event(&provider_info, &log, session_id, &self.mux, Some(req_seq));

        let frame_questions: Vec<Question> = questions
            .iter()
            .map(|q| Question {
                id: q.id.clone(),
                question: q.question.clone(),
                header: q.header.clone(),
                detail: None,
                options: Some(
                    q.options
                        .iter()
                        .map(|o| QuestionOption {
                            label: o.label.clone(),
                            description: o.description.clone(),
                        })
                        .collect(),
                ),
                multi_select: Some(q.multi_select),
                intent: None,
                data: None,
            })
            .collect();
        let request = QuestionRequestedFrame {
            session_id: session_id.into(),
            questions: frame_questions,
            call_id: call_key.map(str::to_string),
            state: None,
            deadline_ms: (timeout_sec > 0).then(|| now_ms() as i64 + timeout_sec * 1000),
        };
        let request_frame = ServerRequest {
            r#type: "server-request".into(),
            rpc_id: rpc_id.clone(),
            method: "question/requested".into(),
            payload: serde_json::to_value(&request).unwrap_or(Value::Null),
        };
        let (tx, rx) = oneshot::channel();
        let mut rx = rx;
        self.pending.lock_recover().insert(
            rpc_id.clone(),
            PendingInteraction {
                kind: PendingKind::Ask { tx },
                frame: request_frame.clone(),
            },
        );
        let _ = self.mux.send(request_frame);
        // drop 守卫:port future 被丢弃(turn 硬中断)→ 清 pending +
        // ask/cancelled 收口 + resolved 帧(live 评审不留悬挂,同
        // PlanReviewGuard;正常路径 disarm)
        let mut guard = AskGuard {
            host: Arc::clone(self),
            session_id: session_id.into(),
            rpc_id: rpc_id.clone(),
            call_id: call_key.map(str::to_string),
            log: Arc::clone(&log),
            provider: provider_info.clone(),
            disarmed: false,
        };
        // 三路竞速:应答 oneshot / 会话软取消令牌 / 超时睡眠(timeout ≤ 0
        // 无第三路)。工具执行是引擎里的裸 await,阻塞在 rx 时引擎走不到
        // 取消检查点——点「停止」只置令牌无法唤醒,必须与令牌竞速。rx 以
        // &mut 参与 select:超时臂胜出时通道不拆,同刻送达的应答仍可收割。
        enum AskOutcome {
            Answered(Result<Result<String, String>, oneshot::error::RecvError>),
            Cancelled,
            TimedOut,
        }
        let outcome = match (self.session_cancel(session_id), timeout_sec > 0) {
            (Some(cancel), true) => tokio::select! {
                res = &mut rx => AskOutcome::Answered(res),
                _ = cancel.cancelled() => AskOutcome::Cancelled,
                _ = tokio::time::sleep(Duration::from_secs(timeout_sec.max(1) as u64)) => AskOutcome::TimedOut,
            },
            (Some(cancel), false) => tokio::select! {
                res = &mut rx => AskOutcome::Answered(res),
                _ = cancel.cancelled() => AskOutcome::Cancelled,
            },
            (None, true) => tokio::select! {
                res = &mut rx => AskOutcome::Answered(res),
                _ = tokio::time::sleep(Duration::from_secs(timeout_sec.max(1) as u64)) => AskOutcome::TimedOut,
            },
            (None, false) => AskOutcome::Answered((&mut rx).await),
        };
        // 超时收口:pending 仍是 Ask 则变形 Continued(迟到应答走 steer;
        // 重放帧切 continued 形态,baseline 零改动);respond 同刻先到则
        // 收编其应答(respond 摘表后 send/drop 即时,await 立返)
        let mut pending_result: Option<String> = None;
        let answer: Result<String, String> = match outcome {
            AskOutcome::Answered(res) => res
                .map_err(|_| "ask_user_question 未被应答".to_string())
                .flatten(),
            AskOutcome::Cancelled => Err("__session_cancelled__".to_string()),
            AskOutcome::TimedOut => {
                let morphed = {
                    let mut pending = self.pending.lock_recover();
                    match pending.get_mut(&rpc_id) {
                        Some(PendingInteraction {
                            kind: kind @ PendingKind::Ask { .. },
                            frame,
                        }) => {
                            *kind = PendingKind::AskContinued {
                                questions: questions.to_vec(),
                                call_id: call_id.to_string(),
                            };
                            if let Some(obj) = frame.payload.as_object_mut() {
                                obj.insert("state".into(), Value::String("continued".into()));
                                obj.remove("deadlineMs");
                            }
                            true
                        }
                        _ => false,
                    }
                };
                if morphed {
                    ask_settle(
                        &log,
                        &provider_info,
                        session_id,
                        &self.mux,
                        liuma_tools::ask_question::ask_terminal_envelope(
                            "ask/timed-out",
                            &rpc_id,
                            call_key,
                            now_ms() as i64,
                        ),
                    );
                    let _ = self.mux.send(frame(
                        "question/resolved",
                        serde_json::to_value(QuestionResolvedFrame {
                            session_id: session_id.into(),
                            question_rpc_id: rpc_id.clone(),
                            outcome: "timed-out".into(),
                        })
                        .unwrap_or(Value::Null),
                    ));
                    pending_result = Some(
                        serde_json::to_string(&json!({
                            "pending": true,
                            "callId": call_id,
                            "message": ASK_TIMED_OUT_NOTICE,
                        }))
                        .unwrap_or_default(),
                    );
                    Ok(String::new())
                } else {
                    rx.await
                        .map_err(|_| "ask_user_question 未被应答".to_string())
                        .flatten()
                }
            }
        };
        guard.disarmed = true;
        if let Some(text) = pending_result {
            return Ok(text);
        }
        match answer {
            Ok(text) => {
                let answers = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("answers").cloned());
                ask_settle(
                    &log,
                    &provider_info,
                    session_id,
                    &self.mux,
                    liuma_tools::ask_question::ask_answered_envelope(
                        &rpc_id,
                        call_key,
                        answers.as_ref(),
                        false,
                        now_ms() as i64,
                    ),
                );
                let _ = self.mux.send(frame(
                    "question/resolved",
                    serde_json::to_value(QuestionResolvedFrame {
                        session_id: session_id.into(),
                        question_rpc_id: rpc_id.clone(),
                        outcome: "answered".into(),
                    })
                    .unwrap_or(Value::Null),
                ));
                Ok(text)
            }
            Err(e) if e == "__session_cancelled__" => {
                self.pending.lock_recover().remove(&rpc_id);
                ask_settle(
                    &log,
                    &provider_info,
                    session_id,
                    &self.mux,
                    liuma_tools::ask_question::ask_terminal_envelope(
                        "ask/cancelled",
                        &rpc_id,
                        call_key,
                        now_ms() as i64,
                    ),
                );
                let _ = self.mux.send(frame(
                    "question/resolved",
                    serde_json::to_value(QuestionResolvedFrame {
                        session_id: session_id.into(),
                        question_rpc_id: rpc_id.clone(),
                        outcome: "cancelled".into(),
                    })
                    .unwrap_or(Value::Null),
                ));
                Err(ASK_USER_CANCELLED.to_string())
            }
            // 用户放弃(respond Err):pending 已由 respond 清;落终局 +
            // resolved,否则冷恢复会把用户明确取消的题重问一遍
            Err(e) if e == ASK_USER_CANCELLED => {
                ask_settle(
                    &log,
                    &provider_info,
                    session_id,
                    &self.mux,
                    liuma_tools::ask_question::ask_terminal_envelope(
                        "ask/cancelled",
                        &rpc_id,
                        call_key,
                        now_ms() as i64,
                    ),
                );
                let _ = self.mux.send(frame(
                    "question/resolved",
                    serde_json::to_value(QuestionResolvedFrame {
                        session_id: session_id.into(),
                        question_rpc_id: rpc_id.clone(),
                        outcome: "cancelled".into(),
                    })
                    .unwrap_or(Value::Null),
                ));
                Err(e)
            }
            // 形状拒答(裁决缘由已由 respond 经 tx 送进工具结果)/通道死:
            // 不落终局事件——拒答可诊断,重启 re-ask 同题无害
            Err(e) => Err(e),
        }
    }

    /// 计划评审(turn 内阻塞——exit_plan_mode 工具经 PlanReviewPort 直呼;
    /// 与冷恢复 re-ask 共用 [`plan_question_frame`] 问询形状):
    /// 落 plan/submitted + seq 定向回声 → 广播 question/requested →
    /// 等待应答(与取消令牌竞速,对齐 ask 通道)→ 落终局事件 → 返回决定。
    ///
    /// 终局语义:
    /// - 批准:`plan/approved` + `session/mode{standard}`(chip 随回声熄灭;
    ///   每 step header 重建使下一步立即失去 plan 段,实现即刻开始)
    /// - 拒绝:`plan/declined`(带可选 feedback),**留在 plan 模式**——
    ///   反馈经工具错误结果回传模型修订重提
    /// - 关闭/停止/通道死:`plan/cancelled`,Err = 「等待用户说话」文案
    pub async fn review_plan(
        self: &Arc<Self>,
        session_id: &str,
        plan: &str,
    ) -> Result<liuma_plan::PlanReviewDecision, String> {
        let provider_info = self.route_info(session_id);
        let log = {
            let slots = self.sessions.read_recover();
            let Some(slot) = slots.get(session_id) else {
                return Err("计划评审:会话不存在".into());
            };
            let Ok(inner) = slot.inner() else {
                return Err("计划评审:会话未完成装配".into());
            };
            Arc::clone(&inner.log)
        };
        // plan/submitted 先落档(评审打开期间聊天流即有计划卡);
        // 落档失败不放评审(审计原子性)
        let submitted_seq = splice_event(
            &log,
            liuma_plan::plan_envelope("plan/submitted", plan, None, now_ms() as i64),
        )
        .ok_or_else(|| "计划评审:计划提交落档失败".to_string())?;
        broadcast_event(
            &provider_info,
            &log,
            session_id,
            &self.mux,
            Some(submitted_seq),
        );

        let rpc_id = Uuid::now_v7().to_string();
        let request_frame = plan_question_frame(session_id, &rpc_id, plan);
        let (tx, rx) = oneshot::channel();
        self.pending.lock_recover().insert(
            rpc_id.clone(),
            PendingInteraction {
                kind: PendingKind::Plan {
                    approve_label: PLAN_APPROVE_LABEL.into(),
                    tx,
                },
                frame: request_frame.clone(),
            },
        );
        let _ = self.mux.send(request_frame);

        // drop 守卫:port future 被丢弃(turn 硬中断)→ 清 pending +
        // plan/cancelled 收口 + resolved 帧(评审不留悬挂;正常路径 disarm)
        let mut guard = PlanReviewGuard {
            host: Arc::clone(self),
            session_id: session_id.into(),
            rpc_id: rpc_id.clone(),
            plan: plan.to_string(),
            log: Arc::clone(&log),
            provider: provider_info.clone(),
            disarmed: false,
        };

        // 取消竞速:会话软取消令牌与应答 oneshot 并行等待(工具执行是
        // 引擎裸 await,不竞速则「停止」只置令牌无法唤醒;取消即清 pending、
        // 广播 resolved 收卡)
        let answer = match self.session_cancel(session_id) {
            Some(cancel) => tokio::select! {
                res = rx => res.map_err(|_| "评审通道已关闭".to_string()),
                _ = cancel.cancelled() => Err("__session_cancelled__".to_string()),
            },
            None => rx.await.map_err(|_| "评审通道已关闭".to_string()),
        };
        guard.disarmed = true;
        self.pending.lock_recover().remove(&rpc_id);

        // 终局事件 + 回声 + resolved(拒绝留 plan 模式 = 与 live/cold 一致)
        let (result, frame_outcome) = match answer {
            Ok(QuestionAnswer::Approve) => {
                let seqs = [
                    splice_event(
                        &log,
                        liuma_plan::plan_envelope("plan/approved", plan, None, now_ms() as i64),
                    ),
                    splice_event(&log, liuma_plan::mode_envelope("standard", now_ms() as i64)),
                ];
                for seq in seqs.into_iter().flatten() {
                    broadcast_event(&provider_info, &log, session_id, &self.mux, Some(seq));
                }
                (Ok(liuma_plan::PlanReviewDecision::Approve), "approved")
            }
            Ok(QuestionAnswer::Decline { feedback }) => {
                let seq = splice_event(
                    &log,
                    liuma_plan::plan_envelope(
                        "plan/declined",
                        plan,
                        feedback.as_deref(),
                        now_ms() as i64,
                    ),
                );
                if let Some(seq) = seq {
                    broadcast_event(&provider_info, &log, session_id, &self.mux, Some(seq));
                }
                (
                    Ok(liuma_plan::PlanReviewDecision::Decline { feedback }),
                    "declined",
                )
            }
            // 用户关闭评审(Err 应答)/通道死/停止键:统一「等待用户说话」
            Ok(QuestionAnswer::Cancel) | Err(_) => {
                let seq = splice_event(
                    &log,
                    liuma_plan::plan_envelope("plan/cancelled", plan, None, now_ms() as i64),
                );
                if let Some(seq) = seq {
                    broadcast_event(&provider_info, &log, session_id, &self.mux, Some(seq));
                }
                (
                    Err(liuma_plan::DISMISSED_REVIEW_ERROR.to_string()),
                    "cancelled",
                )
            }
        };
        let _ = self.mux.send(frame(
            "question/resolved",
            serde_json::to_value(QuestionResolvedFrame {
                session_id: session_id.into(),
                question_rpc_id: rpc_id,
                outcome: frame_outcome.into(),
            })
            .unwrap_or(Value::Null),
        ));
        result
    }

    /// 沙箱升级审批(闸门宿主面):审计对 splice 直写(asked → 问询 →
    /// decided,时序先于其所批准的执行);approval=never 入口即拒
    /// (不问任何应答方,不可绕过);闲时调用拒绝不落档(审批必须被
    /// open turn 包住)。
    pub async fn request_escalation(
        self: &Arc<Self>,
        session_id: &str,
        req: liuma_tools::EscalationRequest,
    ) -> liuma_tools::ApprovalOutcome {
        use liuma_tools::ApprovalOutcome;
        // open turn 校验:闸门只能由运行中的工具发起(闲时不问不落档)
        let log = {
            let slots = self.sessions.read_recover();
            let Some(slot) = slots.get(session_id) else {
                return ApprovalOutcome::Unavailable;
            };
            if !slot.running.load(std::sync::atomic::Ordering::Relaxed) {
                return ApprovalOutcome::Unavailable;
            }
            let Ok(inner) = slot.inner() else {
                return ApprovalOutcome::Unavailable;
            };
            Arc::clone(&inner.log)
        };

        // 审计对:asked(理由自包含,审计与审批卡同源)
        let reason = format!(
            "escalate sandbox to {}: {}",
            crate::permission::sandbox_mode_name(req.target_mode),
            req.justification
        );
        let audit_id = Uuid::now_v7().to_string();
        // 守卫持独立克隆(闭包借用原值;守卫的生命周期覆盖 await)
        let guard_log = Arc::clone(&log);
        let splice = |ev: EventEnvelope| splice_event(&log, ev);

        // approval=never:入口即拒(不可绕过)——审计对仍落(asked 无 risk
        // + decided rejected),评审员零调用(never 语义不被 advisory 触碰)
        if self.session_approval(session_id) == "never" {
            let asked = splice(EventEnvelope::new(
                "approval/asked",
                now_ms() as i64,
                json!({
                    "id": audit_id,
                    "toolName": req.tool_name,
                    "reason": reason,
                }),
            ));
            if asked.is_none() {
                // 落账失败绝不返回决定(审计原子性)
                return ApprovalOutcome::Unavailable;
            }
            splice(decided_envelope(&audit_id, "rejected"));
            return ApprovalOutcome::Rejected;
        }

        // 风险评审(advisory,fail-open):只发生在真人会被问到的路径;
        // 标注进 asked 载荷与问询卡 data.risk 两处
        let risk = self
            .review_approval_risk(
                session_id,
                liuma_decision::scenarios::approvals::ReviewInput {
                    tool_name: req.tool_name.clone(),
                    command: req.command.clone(),
                    target_mode: crate::permission::sandbox_mode_name(req.target_mode).into(),
                    justification: req.justification.clone(),
                },
            )
            .await;
        let mut asked_data = json!({
            "id": audit_id,
            "toolName": req.tool_name,
            "reason": reason,
        });
        if let Some(risk) = &risk {
            asked_data["risk"] = risk.clone();
        }
        let asked = splice(EventEnvelope::new(
            "approval/asked",
            now_ms() as i64,
            asked_data,
        ));
        if asked.is_none() {
            // 落账失败绝不返回决定(审计原子性)
            return ApprovalOutcome::Unavailable;
        }

        // 问询(骑问答通道;intent 分流桌面审批卡,data = 结构化载荷)
        let current_mode = self.session_sandbox_mode(session_id);
        let rpc_id = Uuid::now_v7().to_string();
        let mut question_data = json!({
            "toolName": req.tool_name,
            "command": req.command,
            "currentMode": current_mode,
            "targetMode": crate::permission::sandbox_mode_name(req.target_mode),
        });
        if let Some(risk) = &risk {
            question_data["risk"] = risk.clone();
        }
        let question = Question {
            id: audit_id.clone(),
            question: req.justification.clone(),
            header: Some("沙箱升级审批".into()),
            detail: None,
            options: None,
            multi_select: Some(false),
            intent: Some(json!({ "kind": "sandbox-escalation" })),
            data: Some(question_data),
        };
        let request = QuestionRequestedFrame {
            session_id: session_id.into(),
            questions: vec![question],
            call_id: None,
            state: None,
            deadline_ms: None,
        };
        let request_frame = ServerRequest {
            r#type: "server-request".into(),
            rpc_id: rpc_id.clone(),
            method: "question/requested".into(),
            payload: serde_json::to_value(&request).unwrap_or(Value::Null),
        };
        let (tx, rx) = oneshot::channel();
        self.pending.lock_recover().insert(
            rpc_id.clone(),
            PendingInteraction {
                kind: PendingKind::Approval { tx },
                frame: request_frame.clone(),
            },
        );
        let _ = self.mux.send(request_frame);

        // drop 守卫:port future 被丢弃(turn 取消/中断)→ 清 pending +
        // 落 decided(cancelled) 收口(升级路径不复制 ask 通道悬挂缺陷)
        let mut guard = ApprovalGuard {
            host: Arc::clone(self),
            session_id: session_id.into(),
            rpc_id: rpc_id.clone(),
            audit_id: audit_id.clone(),
            log: guard_log,
            disarmed: false,
        };
        // 取消竞速(同 ask_questions):工具裸 await 使引擎走不到取消
        // 检查点,审批卡期间点「停止」需在此收口——令牌触发即清 pending
        // 转 Cancelled,工具返回后引擎安全点收尾 turn。
        let cancel = self.session_cancel(session_id);
        let outcome = match cancel {
            Some(cancel) => {
                tokio::select! {
                    res = rx => res.unwrap_or(ApprovalOutcome::Cancelled),
                    _ = cancel.cancelled() => {
                        self.pending.lock_recover().remove(&rpc_id);
                        ApprovalOutcome::Cancelled
                    }
                }
            }
            None => rx.await.unwrap_or(ApprovalOutcome::Cancelled),
        };
        guard.disarmed = true;
        splice(decided_envelope(&audit_id, outcome_name(outcome)));
        let _ = self.mux.send(frame(
            "question/resolved",
            serde_json::to_value(QuestionResolvedFrame {
                session_id: session_id.into(),
                question_rpc_id: rpc_id,
                outcome: outcome_name(outcome).into(),
            })
            .unwrap_or(Value::Null),
        ));
        outcome
    }

    /// 从 JSON 数组发起问答(帧形状与工具面一致;桌面端到端测试入口)。
    /// 数组元素 = {id, question, header?, options?[{label, description?}], multi_select?}
    pub async fn ask_questions_json(
        self: &Arc<Self>,
        session_id: &str,
        questions: Vec<Value>,
    ) -> Result<String, String> {
        let items: Vec<liuma_tools::QuestionItem> = questions
            .into_iter()
            .map(|q| {
                Ok(liuma_tools::QuestionItem {
                    id: q["id"].as_str().ok_or("questions[].id 必填")?.to_string(),
                    question: q["question"]
                        .as_str()
                        .ok_or("questions[].question 必填")?
                        .to_string(),
                    header: q["header"].as_str().map(String::from),
                    options: q["options"]
                        .as_array()
                        .map(|os| {
                            os.iter()
                                .map(|o| {
                                    Ok(liuma_tools::QuestionOption {
                                        label: o["label"]
                                            .as_str()
                                            .ok_or("options[].label 必填")?
                                            .to_string(),
                                        description: o["description"].as_str().map(String::from),
                                    })
                                })
                                .collect::<Result<Vec<_>, String>>()
                        })
                        .transpose()?
                        .unwrap_or_default(),
                    multi_select: q["multi_select"].as_bool().unwrap_or(false),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        // JSON 直呼面(测试/夹具):无行归属、阻塞语义
        self.ask_questions(session_id, "", &items, -1).await
    }

    /// 执行 slash 命令(host 直接执行,非发模型——
    /// `command.execute` 语义)。`line` 含 `/name args`;返回结果文本
    /// (菜单/flow 节点呈现)。未知命令或参数错 → Err。
    pub async fn execute_command(
        self: &Arc<Self>,
        session_id: &str,
        line: &str,
    ) -> Result<Value, RpcError> {
        let line = line.trim_start();
        let cmd = line.split_whitespace().next().unwrap_or_default();
        let name = cmd.trim_start_matches('/');
        let args = line[cmd.len()..].trim();
        match name {
            "plan" => {
                let mode = match args {
                    "on" => "plan",
                    "" => "plan",
                    "off" => "standard",
                    other => {
                        return Err(RpcError::bad_request(format!(
                            "/plan 参数必须为空/on/off(收到 {other})"
                        )));
                    }
                };
                let side = session_id.to_string();
                let mode_str = mode.to_string();
                self.set_mode(&side, &mode_str).await?;
                Ok(json!({ "accepted": true, "mode": mode_str }))
            }
            "export" => {
                use base64::Engine as _;
                let id = session_id.to_string();
                let bytes = self.export_session_zip(&id, false)?;
                let base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                Ok(json!({ "kind": "export", "data": base64 }))
            }
            "goal" => {
                if args.is_empty() {
                    return self.goal_state(session_id);
                }
                let (verb, _rest) = match args.split_once(char::is_whitespace) {
                    Some((v, r)) => (v, r),
                    None => (args, ""),
                };
                match verb {
                    "clear" => {
                        self.goal_clear(session_id)?;
                        Ok(json!({ "accepted": true, "cleared": true }))
                    }
                    _ => self.goal_create(session_id, args),
                }
            }
            "compact" => {
                // 受理即返回:压缩 = 驱动侧分钟级摘要任务(经 Job 通道与
                // turn 串行);完成/失败经 compaction/summary|error 帧
                // 通告(桌面标记行/通告行)
                let slot = self.attach(session_id)?;
                let inner = slot.inner()?;
                inner
                    .queue_tx
                    .send(Job::Compact)
                    .map_err(|_| RpcError::internal("session worker 已退出"))?;
                Ok(json!({ "accepted": true, "kind": "compact" }))
            }
            other => Err(RpcError::bad_request(format!("未知命令 /{other}"))),
        }
    }

    /// session.attachment:读一张本会话日志引用的图片(授权 = 日志引用)。
    /// 返回 {attachment: ref, data: base64}。
    pub fn read_attachment(
        self: &Arc<Self>,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<Value, RpcError> {
        let slot = self.attach(session_id)?;
        let inner = slot.inner()?;
        let referenced = {
            // 恢复式取锁:中毒也取回原值(此前 let-else 让附件引用解析以
            // 「log 锁中毒」失败)
            let log = inner.log.lock_recover();
            log.iter().find_map(|ev| match ev.r#type.as_ref() {
                "user/message" => liuma_attachment::image_blocks(&ev.data["content"])
                    .iter()
                    .filter_map(liuma_attachment::ImageAttachmentRef::from_block)
                    .find(|r| r.attachment_id == attachment_id),
                "agent/inbox/spliced" => ev.data["inserted"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m["images"].as_array())
                    .flatten()
                    .filter_map(|r| {
                        serde_json::from_value::<liuma_attachment::ImageAttachmentRef>(r.clone())
                            .ok()
                    })
                    .find(|r| r.attachment_id == attachment_id),
                // MCP 图片桥:tool/result 携带的 images 引用数组(授权 =
                // 日志引用,与 user 图同一语义)
                "tool/result" => ev.data["images"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| {
                        serde_json::from_value::<liuma_attachment::ImageAttachmentRef>(r.clone())
                            .ok()
                    })
                    .find(|r| r.attachment_id == attachment_id),
                _ => None,
            })
        };
        let Some(r#ref) = referenced else {
            return Err(RpcError {
                code: "attachment-error".into(),
                message: "attachment is not referenced by this session".into(),
                details: json!({ "reason": "ATTACHMENT_NOT_REFERENCED" }),
            });
        };
        let bytes = self
            .attachments
            .read_image(attachment_id)
            .map_err(|e| RpcError {
                code: "attachment-error".into(),
                message: format!("附件读取失败:{e}"),
                details: json!({ "reason": e.reason() }),
            })?;
        use base64::Engine as _;
        Ok(json!({
            "attachment": r#ref,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }))
    }

    /// session.prompt:文本块拼接入队或中途注入;
    /// mode = queue(追加为下一 turn)| steer(注入运行中 turn)。
    /// `/plan on|off` 斜杠快路直切模式(image → attachment-error)。
    pub async fn prompt(
        self: &Arc<Self>,
        session_id: &str,
        content: &[Value],
        mode: &str,
    ) -> Result<Value, RpcError> {
        self.prompt_inner(session_id, content, mode, Vec::new())
            .await
    }

    /// session.prompt + 注入上下文(4a 完整溯源模型):`contexts` 为待 commit 的
    /// user/message 注入载荷(含 source 染色,kind≠user);驱动并入注入数组交
    /// 引擎,在用户消息**之后**依序落档,作为独立注入行进入模型可见流
    /// (preStep 注入语义)。
    pub async fn prompt_with_contexts(
        self: &Arc<Self>,
        session_id: &str,
        content: &[Value],
        mode: &str,
        contexts: Vec<Value>,
    ) -> Result<Value, RpcError> {
        self.prompt_inner(session_id, content, mode, contexts).await
    }

    /// prompt 实现(两公开入口共用;contexts 为空时即纯 prompt)。
    async fn prompt_inner(
        self: &Arc<Self>,
        session_id: &str,
        content: &[Value],
        mode: &str,
        contexts: Vec<Value>,
    ) -> Result<Value, RpcError> {
        let prompt_mode = match mode {
            "queue" => PromptMode::Queue,
            "steer" => PromptMode::Steer,
            other => {
                return Err(RpcError::bad_request(format!(
                    "mode 取值必须为 queue 或 steer(收到 {other})"
                )));
            }
        };
        // attach 前确保模型清单就绪:探测在 describe 之外也会发生
        // (直发 prompt / 重启后首条消息,装配不能落到编造的默认模型名)
        self.ensure_models().await;
        let mut text = String::new();
        let mut images = Vec::new();
        let mut files = Vec::new();
        for part in content {
            match part["type"].as_str() {
                Some("text") => text.push_str(part["text"].as_str().unwrap_or_default()),
                // 图片准入(按 content 块出现序处理):canonical base64 解码
                // → 白名单/数量/大小/解码校验 → 内容寻址落盘 → 持久引用入队
                Some("image") => {
                    use base64::Engine as _;
                    let media_type = part["mediaType"].as_str().and_then(ImageMediaType::parse);
                    let Some(media_type) = media_type else {
                        return Err(RpcError {
                            code: "attachment-error".into(),
                            message: "仅支持 PNG、JPG、WebP、GIF 格式的图片".into(),
                            details: json!({ "reason": "UNSUPPORTED_IMAGE_TYPE" }),
                        });
                    };
                    let data = part["data"].as_str().and_then(|d| {
                        base64::engine::general_purpose::STANDARD
                            .decode(d)
                            .ok()
                            .filter(|bytes| !bytes.is_empty())
                    });
                    let Some(data) = data else {
                        return Err(RpcError {
                            code: "attachment-error".into(),
                            message: "图片编码无效".into(),
                            details: json!({ "reason": "INVALID_IMAGE_BASE64" }),
                        });
                    };
                    images.push(liuma_attachment::SaveImage {
                        data,
                        media_type,
                        name: part["name"].as_str().map(String::from),
                    });
                }
                // 文件准入:无 MIME/大小限制,直传源路径
                // 流式落盘;引用带净化显示名
                Some("file") => {
                    let Some(name) = part["name"].as_str().filter(|n| !n.is_empty()) else {
                        return Err(RpcError {
                            code: "attachment-error".into(),
                            message: "文件附件缺少名称".into(),
                            details: json!({ "reason": "INVALID_FILE_NAME" }),
                        });
                    };
                    let Some(source_path) = part["sourcePath"].as_str() else {
                        return Err(RpcError {
                            code: "attachment-error".into(),
                            message: "文件附件缺少源路径".into(),
                            details: json!({ "reason": "INVALID_FILE_SOURCE" }),
                        });
                    };
                    files.push(liuma_attachment::SaveFile {
                        source_path: source_path.into(),
                        name: name.to_string(),
                    });
                }
                _ => {}
            }
        }
        let refs = if images.is_empty() {
            Vec::new()
        } else {
            self.attachments
                .save_images(&images, 0, 0)
                .map_err(|e| RpcError {
                    code: "attachment-error".into(),
                    message: format!("图片附件被拒:{e}"),
                    details: json!({ "reason": e.reason() }),
                })?
        };
        let file_refs = if files.is_empty() {
            Vec::new()
        } else {
            let mut saved = Vec::with_capacity(files.len());
            for f in &files {
                saved.push(self.attachments.save_file(f).map_err(|e| RpcError {
                    code: "attachment-error".into(),
                    message: format!("文件附件被拒:{e}"),
                    details: json!({ "reason": e.reason() }),
                })?);
            }
            saved
        };
        let trimmed = text.trim();
        // 命令统一短路(command.execute 语义——命令不走模型面)。
        // 命令名 plan/compact/goal/export;附件带命令 → 全批拒
        // (command.imagesUnsupported;文件同规则)。
        let cmd_name = trimmed
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_start_matches('/');
        if matches!(cmd_name, "plan" | "compact" | "goal" | "export") {
            if !refs.is_empty() {
                return Err(RpcError {
                    code: "attachment-error".into(),
                    message: format!("/{} 不接受图片附件,请先移除图片", cmd_name),
                    details: json!({ "reason": "COMMAND_IMAGES_UNSUPPORTED" }),
                });
            }
            if !file_refs.is_empty() {
                return Err(RpcError {
                    code: "attachment-error".into(),
                    message: format!("/{} 不接受文件附件,请先移除文件", cmd_name),
                    details: json!({ "reason": "COMMAND_FILES_UNSUPPORTED" }),
                });
            }
            return self.execute_command(session_id, trimmed).await;
        }

        let slot = self.attach(session_id)?;
        let inner = slot.inner()?;
        // 消息 id 宿主预分配(v7):队列帧 / 认领 splice / user/message 共用;
        // 随回执一并返回——桌面端乐观显示(RPC 返回即插 pending 气泡,
        // user/message 帧到达后按同 id 原位替换)的去重键
        let id = Uuid::now_v7().to_string();
        inner
            .queue_tx
            .send(Job::Prompt {
                id: id.clone(),
                text,
                images: refs,
                files: file_refs,
                mode: prompt_mode,
                contexts,
            })
            .map_err(|_| RpcError::internal("session worker 已退出"))?;
        Ok(json!({ "accepted": true, "id": id }))
    }

    /// session.updateQueue:队列条目变更(edit / remove / steer)。
    /// 错误码:queue-item-not-found / steer-unavailable /
    /// queue-edit-non-text。会话未附着 = 无队列存在 → queue-item-not-found。
    pub async fn update_queue(
        self: &Arc<Self>,
        session_id: &str,
        item_id: &str,
        action: &Value,
    ) -> Result<Value, RpcError> {
        let action = parse_queue_action(action)?;
        let slot = self.get_slot(session_id).ok_or(RpcError {
            code: "queue-item-not-found".into(),
            message: "queued item is no longer pending".into(),
            details: Value::Null,
        })?;
        let inner = slot.inner.get().ok_or(RpcError {
            code: "queue-item-not-found".into(),
            message: "queued item is no longer pending".into(),
            details: Value::Null,
        })?;
        let (tx, rx) = oneshot::channel();
        inner
            .queue_tx
            .send(Job::UpdateQueue {
                item_id: item_id.into(),
                action,
                reply: tx,
            })
            .map_err(|_| RpcError::internal("session worker 已退出"))?;
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .map_err(|_| RpcError::internal("session worker 响应超时"))?
            .map_err(|_| RpcError::internal("session worker 已退出"))?
    }

    /// 模式切换(worker 执行;落档后广播 plan/mode 回声)
    pub async fn set_mode(
        self: &Arc<Self>,
        session_id: &str,
        mode: &str,
    ) -> Result<Value, RpcError> {
        if !matches!(mode, "standard" | "plan") {
            return Err(RpcError::bad_request("mode 取值必须为 standard 或 plan"));
        }
        let slot = self.attach(session_id)?;
        let inner = slot.inner()?;
        inner
            .queue_tx
            .send(Job::SetMode(mode.into()))
            .map_err(|_| RpcError::internal("session worker 已退出"))?;
        Ok(json!({ "accepted": true }))
    }

    /// session.cancel:软取消令牌(turn 执行中即刻生效,不经队列)
    pub fn cancel_session(&self, session_id: &str) -> bool {
        match self.session_cancel(session_id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// 会话软取消令牌拿取(附着态才有;未附着 = None)。
    /// ask/审批的阻塞等待用它竞速取消:引擎对工具执行是裸 await,
    /// 走不到取消检查点,取消只能在这些等待点收口(见 ask_questions)。
    fn session_cancel(&self, session_id: &str) -> Option<CancelToken> {
        self.get_slot(session_id)
            .and_then(|slot| slot.inner.get().map(|inner| inner.cancel.clone()))
    }

    /// 子代理结算通知入队:投递阶梯内层的薄包装(结算 = 固定文本的
    /// 送达,计划 peer-agent-messaging §1.1)。**不过代理间权限**:
    /// 通知回投是宿主内部通路(子代理结算 → 父 / shell job → 发起
    /// 会话自己),血缘由通路自身保证;父未附着时经第 4 步落 pending
    /// (回归锁:不再静默丢)。
    pub fn notify_subagent_settled(&self, parent_session: &str, text: String, source: Value) {
        let sender = source["senderSessionId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let _ = self.deliver_ladder(&sender, parent_session, &text, source);
    }

    /// 对等消息投递阶梯(计划 §1.1):
    /// ① 权限:归属链三跳(父/同父兄弟/直属子);
    /// ② 驻留活体:全库 jobs 源扫描——running = steer(step 边界认领)、
    ///    idle = 续话开新 turn(source 随 ChildMsg 染色);
    /// ③ 装配态主会话(非 subagent-origin):Job::Notice 入泵通道;
    /// ④ 离线:目标日志落 `agent/inbox/pending`,活体回归时冲账
    ///    (attach 转存 steer / 驻留循环前置输入)。
    /// 失败 = 结构化错误文本(调用方 isError 呈现 = 发送方审计)。
    pub fn send_agent_message(
        &self,
        sender: &str,
        target: &str,
        text: &str,
        source: Value,
    ) -> Result<liuma_tools::DeliveryKind, String> {
        // ① 权限(归属链)
        self.assert_addressable(sender, target)?;
        self.deliver_ladder(sender, target, text, source)
    }

    /// 阶梯内层(②③④,免权限):代理间消息经 send_agent_message 过①后
    /// 进入;通知回投(子代理结算 → 父 / shell job → 发起会话自己)直接
    /// 进入——血缘由通路自身保证,不重复校验。
    fn deliver_ladder(
        &self,
        sender: &str,
        target: &str,
        text: &str,
        source: Value,
    ) -> Result<liuma_tools::DeliveryKind, String> {
        // ② 驻留活体:全库 jobs 源(查找域 = 全库,非本注册表)。
        // 先在锁内收集强引用再投递:deliver 的观察回调会重入
        // jobs_snapshot → jobs_sources 锁,持锁调用 = 死锁
        let registries: Vec<_> = {
            let sources = self.jobs_sources.lock_recover();
            sources.values().filter_map(|w| w.upgrade()).collect()
        };
        for registry in &registries {
            match liuma_tools::subagent::deliver_to_registry_record(
                registry,
                target,
                text,
                source.clone(),
            ) {
                Ok(kind) => return Ok(kind),
                Err(e) if e.ends_with("not found") => continue,
                Err(e) => return Err(e),
            }
        }
        // ③ 装配态主会话(subagent-origin 会话的驱动权专属驻留循环,
        // 不入槽位队列——一律落 ④)
        let target_is_subagent = {
            let dir = self
                .slot_path(target)
                .parent()
                .unwrap_or(&self.slot_path(target))
                .to_path_buf();
            read_session_header(&dir).1.as_deref() == Some("subagent")
        };
        if !target_is_subagent
            && let Some(slot) = self.get_slot(target)
            && let Some(inner) = slot.inner.get()
        {
            let id = Uuid::now_v7().to_string();
            let _ = inner.queue_tx.send(Job::Notice {
                id,
                text: text.to_string(),
                source,
            });
            return Ok(liuma_tools::DeliveryKind::Noticed);
        }
        // ④ 离线收件箱
        self.append_inbox_pending(target, sender, text, source)?;
        Ok(liuma_tools::DeliveryKind::Queued)
    }

    /// sender 的可发清单(list_agents 数据背书):直属子(活体 + 持久
    /// 血缘)、同父兄弟、直接父。状态:running/idle(活体)或 offline。
    pub fn agent_roster(&self, sender: &str) -> Vec<liuma_tools::RosterEntry> {
        let mut out: Vec<liuma_tools::RosterEntry> = Vec::new();
        let mut seen: std::collections::HashSet<String> =
            std::iter::once(sender.to_string()).collect();
        let sender_dir = self
            .slot_path(sender)
            .parent()
            .unwrap_or(&self.slot_path(sender))
            .to_path_buf();
        let (sender_parent, _) = read_session_header(&sender_dir);
        // 全库驻留记录索引(session_id → (label, status)):同父代理群
        // 共用同一注册表,兄弟/子的显示名与活体状态都从这里取——
        // list_agents 是发现面,名字不可缺席
        let mut live: HashMap<String, (String, String)> = HashMap::new();
        for weak in self.jobs_sources.lock_recover().values() {
            let Some(reg) = weak.upgrade() else {
                continue;
            };
            for rec in reg.background_records() {
                let status = if rec.status == "running" {
                    "running"
                } else {
                    "idle"
                };
                live.insert(rec.session_id, (rec.task, status.to_string()));
            }
        }
        // 血缘补全:直属子 + 同父兄弟(驻留在场 → 名字与 running/idle,
        // 否则 offline;list_sessions 有清单缓存)
        for s in self.list_sessions() {
            if s.origin.as_deref() != Some("subagent") || seen.contains(&s.session_id) {
                continue;
            }
            let is_child = s.parent_session_id.as_deref() == Some(sender);
            let is_sibling = sender_parent.is_some()
                && s.parent_session_id == sender_parent
                && s.session_id != sender;
            if !is_child && !is_sibling {
                continue;
            }
            seen.insert(s.session_id.clone());
            let (label, status) = live
                .get(&s.session_id)
                .cloned()
                .unwrap_or_else(|| (String::new(), "offline".into()));
            out.push(liuma_tools::RosterEntry {
                session_id: s.session_id,
                label,
                relation: if is_child { "child" } else { "sibling" }.into(),
                status,
            });
        }
        // 直接父(主会话;装配态给出 running/idle)
        if let Some(parent) = sender_parent {
            let status = match self.get_slot(&parent) {
                Some(slot) if slot.running.load(std::sync::atomic::Ordering::Relaxed) => "running",
                Some(slot) if slot.inner.get().is_some() => "idle",
                _ => "offline",
            };
            out.push(liuma_tools::RosterEntry {
                session_id: parent,
                label: String::new(),
                relation: "parent".into(),
                status: status.into(),
            });
        }
        out
    }

    /// 归属链三跳权限:直接父 + 同父兄弟 + 直属子(主会话范围 =
    /// 直属子);跨树/祖辈/表亲/自身一律拒。
    fn assert_addressable(&self, sender: &str, target: &str) -> Result<(), String> {
        if sender == target {
            return Err("cannot send a message to yourself".into());
        }
        let dir_of = |id: &str| {
            let p = self.slot_path(id);
            p.parent().unwrap_or(&p).to_path_buf()
        };
        let (sender_parent, sender_origin) = read_session_header(&dir_of(sender));
        let (target_parent, target_origin) = read_session_header(&dir_of(target));
        let both_subagents = sender_origin.as_deref() == Some("subagent")
            && target_origin.as_deref() == Some("subagent");
        let ok = (both_subagents && sender_parent.is_some() && sender_parent == target_parent) // 兄弟
            || target_parent.as_deref() == Some(sender) // 子
            || sender_parent.as_deref() == Some(target); // 父
        if !ok {
            return Err(format!(
                "agent {target} is outside your addressable range (direct parent, siblings, direct children)"
            ));
        }
        // terminated(terminate_agent 落的 settled)不可寻址:发消息拒
        if self.last_settled_reason(target).as_deref() == Some("terminated") {
            return Err(format!("agent {target} is terminated"));
        }
        Ok(())
    }

    /// 目标日志末次 `subagent/settled` 的 stopReason(terminated 判定;
    /// 全量 load 只为末事件,冷路径频次低——与 goal_commit 尾读同权衡)
    fn last_settled_reason(&self, target: &str) -> Option<String> {
        let path = self.slot_path(target);
        if !path.exists() {
            return None;
        }
        let events = liuma_host::persistence::jsonl::load_jsonl(&path).ok()?;
        events
            .iter()
            .rev()
            .find(|e| e.r#type == "subagent/settled")
            .and_then(|e| e.data["stopReason"].as_str())
            .map(str::to_string)
    }

    /// 离线收件箱落档(阶梯第 4 步):append lock + 冷写
    /// `agent/inbox/pending {sender, text, id, source}`(ignorable,
    /// 照守卫约定)。seq = 文件尾 + 1(与 goal_commit 冷追加同纪律)。
    fn append_inbox_pending(
        &self,
        target: &str,
        sender: &str,
        text: &str,
        source: Value,
    ) -> Result<(), String> {
        let path = self.slot_path(target);
        if !path.exists() {
            return Err(format!("agent {target} has no session log"));
        }
        let mut data = json!({ "sender": sender, "text": text, "id": Uuid::now_v7().to_string() });
        data["source"] = source;
        let mut ev = EventEnvelope::new_ignorable("agent/inbox/pending", now_ms() as i64, data);
        let append_lock = self.append_locks.lock_for(target);
        let _guard = append_lock.lock_recover();
        let backend = liuma_app::open_backend(&path.display().to_string())
            .map_err(|e| format!("inbox append failed: {e}"))?;
        let last_seq = liuma_app::load_log(&path.display().to_string())
            .map_err(|e| format!("inbox append failed: {e}"))?
            .iter()
            .next_back()
            .map(|e| e.seq)
            .unwrap_or(0);
        ev.seq = last_seq + 1;
        backend
            .append(&ev)
            .map_err(|e| format!("inbox append failed: {e}"))?;
        Ok(())
    }

    /// 认领驻留子代理(防双挂):同 id 只认领一次
    fn claim_child(&self, session_id: &str) -> bool {
        self.live_children
            .lock_recover()
            .insert(session_id.to_string())
    }

    /// 释放驻留认领(驻留退出时)
    fn release_child(&self, session_id: &str) {
        self.live_children.lock_recover().remove(session_id);
    }

    /// 接线子代理注册表为某父会话的 jobs 源:登记弱引用并挂观察
    /// 回调——注册表任何状态变化即向 mux 重广播该父的 jobs 快照。
    pub fn bind_jobs(
        self: &Arc<Self>,
        parent_id: &str,
        registry: liuma_tools::subagent::SubagentRegistry,
    ) {
        registry.set_on_change(Some(Arc::new({
            let host = Arc::downgrade(self);
            let parent = parent_id.to_string();
            move || {
                if let Some(host) = host.upgrade() {
                    host.broadcast_jobs(&parent);
                }
            }
        })));
        self.jobs_sources
            .lock_recover()
            .insert(parent_id.to_string(), registry.downgrade());
    }

    /// 接线 shell job 注册表为某父会话的 jobs 源:登记弱引用并挂观察
    /// 回调——单注册表化后所有父指向同一宿主实例,回调不锚定单一父,
    /// 任一变化即对全部在册父会话重广播(谱系过滤后各得各的行)
    pub fn bind_shell_jobs(self: &Arc<Self>, parent_id: &str, registry: liuma_tools::JobsRegistry) {
        registry.set_on_change(Some(Arc::new({
            let host = Arc::downgrade(self);
            move || {
                if let Some(host) = host.upgrade() {
                    host.broadcast_all_jobs();
                }
            }
        })));
        self.shell_job_sources
            .lock_recover()
            .insert(parent_id.to_string(), registry.downgrade());
    }

    /// 对全部在册父会话重广播 jobs 帧(单注册表的变更回调;锁内只
    /// 收集父 id——回调会重入 [`Self::jobs_snapshot`] 再取两源锁,
    /// 持锁调用 = 死锁)
    pub fn broadcast_all_jobs(&self) {
        let mut parents: Vec<String> = {
            let shell = self.shell_job_sources.lock_recover();
            let subs = self.jobs_sources.lock_recover();
            shell.keys().chain(subs.keys()).cloned().collect()
        };
        parents.sort();
        parents.dedup();
        for parent in parents {
            self.broadcast_jobs(&parent);
        }
    }

    /// 宿主侧停止后台 shell job(任务面板行直呼;与 jobs 工具 stop
    /// 同序:**先置位 stopped 再分离终止**——watcher 只改 running 状态,
    /// 先行置位不会被退出收尾覆盖为 failed)。id 形态 = 帧行的
    /// `job-N`(容错裸数字);找到且在跑且有终止句柄 = true。
    pub async fn stop_shell_job(&self, job_id: &str) -> bool {
        let Ok(n) = job_id.strip_prefix("job-").unwrap_or(job_id).parse::<u64>() else {
            return false;
        };
        // 锁内取句柄并置位,锁外 kill:guard 非 Send,跨 await 会剥掉
        // future 的 Send 界(UI 经 spawn_on_host 在宿主 runtime 上跑)。
        // changed() 必须等 sources 锁全放再触发:变更回调走
        // broadcast_all_jobs,会重入 shell_job_sources——std Mutex 不可
        // 重入,持锁触发 = 自锁死(帧广播不出、进程等不到 kill,
        // 任务条永远显示运行中)
        let taken: Option<(liuma_tools::JobsRegistry, liuma_tools::JobKiller, Duration)> = {
            let sources = self.shell_job_sources.lock_recover();
            let mut found = None;
            for weak in sources.values() {
                let Some(registry) = weak.upgrade() else {
                    continue;
                };
                let hit = {
                    let mut records = registry.lock_recover();
                    match records
                        .iter_mut()
                        .find(|j| j.id == n && j.status == "running")
                    {
                        // 句柄与置位同锁内完成:无句柄不置位(fail-closed,
                        // 半 stopped 会让 watcher 的退出收尾覆盖语义失真)
                        Some(job) => match job.killer.take() {
                            Some(killer) => {
                                job.status = "stopped".into();
                                Some((killer, job.grace))
                            }
                            None => continue,
                        },
                        _ => continue,
                    }
                };
                if let Some((killer, grace)) = hit {
                    found = Some((registry, killer, grace));
                    break;
                }
            }
            found
        };
        match taken {
            Some((registry, killer, grace)) => {
                registry.changed();
                killer.kill_detached(grace).await;
                true
            }
            None => false,
        }
    }

    /// 宿主侧打断子代理(任务面板行直呼;与 interrupt_agent 工具
    /// 同一信号——stop 唤醒 → 当前 turn 令牌取消,LLM 流/bash 即时中断,
    /// 子代理保持可续话)。找到且在跑 = true;已结束/idle = false。
    pub fn interrupt_subagent(&self, child_session_id: &str) -> bool {
        let sources = self.jobs_sources.lock_recover();
        for weak in sources.values() {
            let Some(registry) = weak.upgrade() else {
                continue;
            };
            let stop = {
                let records = registry.lock_recover();
                records
                    .iter()
                    .find(|rec| rec.session_id == child_session_id && rec.status == "running")
                    .and_then(|rec| rec.stop.clone())
            };
            // notify_one 许可语义:与等待注册的竞态窗口不丢信号
            if let Some(stop) = stop {
                stop.notify_one();
                return true;
            }
        }
        false
    }

    /// 子会话事件实时流转发:驻留子代理的每个引擎事件经翻译
    /// 后以 session/event 帧广播(与主会话同帧形态,桌面投影无差别)。
    /// 翻译器按子会话缓存(turn/step 计数器跨事件连续)。
    pub fn relay_subagent_event(&self, session_id: &str, ev: &EventEnvelope) {
        let event = {
            let mut guards = self.subagent_translators.lock_recover();
            let translator = guards
                .entry(session_id.to_string())
                .or_insert_with(|| Translator::new(self.route_info(session_id)));
            translator.translate(ev)
        };
        if let Some(event) = event
            && let Some(f) = event_frame(session_id, event)
        {
            let _ = self.mux.send(f);
        }
    }

    /// 向 mux 广播某父会话的后台任务清单(session/jobs 帧;
    /// onJobsChanged 语义):子代理行 + shell job 行合并,任一源变化
    /// 即整帧重发(客户端整体替换)。两源俱失 = 无任务可报,静默返回
    pub fn broadcast_jobs(&self, parent_id: &str) {
        let Some(jobs) = self.jobs_snapshot(parent_id) else {
            return;
        };
        // 先落日志再广播(因果序:订阅方据帧看到的状态必已落档)
        self.record_job_events(parent_id, &jobs);
        let _ = self.mux.send(frame(
            "session/jobs",
            json!({ "sessionId": parent_id, "jobs": jobs.clone() }),
        ));
        // 子会话运行态同步(host 总线;驱动侧栏点/标题计时,与主会话同帧)。
        // shell job 非会话,不驱动侧栏运行态
        for job in jobs.iter().filter(|j| j["kind"] == "subagent") {
            self.host
                .send(frame(
                    "host/session-status",
                    serde_json::to_value(HostSessionStatus {
                        session_id: job["id"].as_str().unwrap_or_default().to_string(),
                        running: job["status"] == "running",
                    })
                    .unwrap_or(Value::Null),
                ))
                .ok();
        }
    }

    /// job 生命周期落档:对父会话帧做 diff——新任务落 `job/spawned`,
    /// 离开 running 落 `job/settled`(只记有主 shell 行;子代理行有
    /// 自身日志的子代理/结算标记,无主记录无谱系锚)。种子缺省从日志
    /// fold 播种:host 重启后首帧不得把历史任务重记 spawned。落档失败
    /// 不阻断呈现(尽力而为;下次状态变化再补)
    fn record_job_events(&self, parent_id: &str, jobs: &[Value]) {
        let relevant: Vec<&Value> = jobs
            .iter()
            .filter(|j| j["kind"] == "shell" && j["owner"].as_str().is_some_and(|o| !o.is_empty()))
            .collect();
        if relevant.is_empty() {
            return;
        }
        let slots = self.sessions.read_recover();
        let Some(inner) = slots.get(parent_id).and_then(|s| s.inner.get()) else {
            return;
        };
        let mut events: Vec<EventEnvelope> = Vec::new();
        {
            let mut seeds = self.job_frame_seeds.lock_recover();
            let seed_map = seeds.entry(parent_id.to_string()).or_insert_with(|| {
                fold_job_rows(&inner.log)
                    .into_iter()
                    .filter_map(|row| {
                        Some((
                            row["id"].as_str()?.to_string(),
                            row["status"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            });
            for j in relevant {
                let job_id = j["id"].as_str().unwrap_or_default().to_string();
                let status = j["status"].as_str().unwrap_or_default().to_string();
                match seed_map.get(&job_id).map(String::as_str) {
                    None => {
                        events.push(EventEnvelope::new_ignorable(
                            "job/spawned",
                            now_ms() as i64,
                            json!({
                                "jobId": job_id,
                                "owner": j["owner"],
                                "label": j["label"],
                                "startedAt": j["startedAt"],
                            }),
                        ));
                        if status != "running" {
                            // 首见即终态:补记 spawned+settled 成对
                            events.push(job_settled_event(&job_id, j));
                        }
                    }
                    Some("running") if status != "running" => {
                        events.push(job_settled_event(&job_id, j));
                    }
                    _ => {}
                }
                seed_map.insert(job_id, status);
            }
        }
        for ev in events {
            let _ = inner.log.lock_recover().append(ev);
        }
    }

    /// job 生命周期补账(attach 冷加载窗口,与 dangling 修复同守卫):
    /// spawned 无后续 settled/lost = 上进程遗留,补 job/lost(事件时刻
    /// = 终止的事实边界,回放行据此定格时长);活注册表在场的 id 跳过
    /// ——detach 后重挂的会话,任务可能仍在宿主注册表里跑
    fn mark_lost_jobs(&self, log: &Arc<Mutex<EventLog>>) {
        let events =
            log.lock_recover()
                .collect_of_types(&["job/spawned", "job/settled", "job/lost"]);
        let live: std::collections::HashSet<String> = self
            .jobs
            .snapshot()
            .iter()
            .map(|j| format!("job-{}", j.id))
            .collect();
        let mut open: Vec<String> = Vec::new();
        let mut closed: std::collections::HashSet<String> = std::collections::HashSet::new();
        for ev in events {
            let Some(job) = ev.data["jobId"].as_str().map(str::to_string) else {
                continue;
            };
            if ev.r#type == "job/spawned" {
                open.push(job);
            } else {
                closed.insert(job);
            }
        }
        for job in open {
            if closed.contains(&job) || live.contains(&job) {
                continue;
            }
            let ev = EventEnvelope::new_ignorable(
                "job/lost",
                now_ms() as i64,
                json!({ "jobId": job, "reason": "host-restart" }),
            );
            let _ = log.lock_recover().append(ev);
        }
    }

    /// 某父会话的后台任务行(子代理 + shell 合并快照;两源俱失 =
    /// None,源存活无记录 = Some(空)——客户端整体替换语义)
    fn jobs_snapshot(&self, parent_id: &str) -> Option<Vec<Value>> {
        let mut jobs: Vec<Value> = Vec::new();
        let mut alive = false;
        {
            let mut sources = self.jobs_sources.lock_recover();
            match sources.get(parent_id).and_then(|w| w.upgrade()) {
                Some(registry) => {
                    alive = true;
                    jobs.extend(registry.background_records().iter().map(|r| {
                        // 状态映射 SessionJob:running/completed/killed/failed;
                        let (status, detail) = match r.status.as_str() {
                            "running" => ("running", None),
                            "idle" => ("completed", Some("可继续")),
                            "cancelled" => ("killed", None),
                            "failed" => ("failed", None),
                            // 终止 = killed 族终态:行退场(不进待命集合)
                            "terminated" => ("killed", None),
                            _ => ("completed", None),
                        };
                        let mut job = json!({
                            "id": r.session_id,
                            "kind": "subagent",
                            "label": r.task,
                            "status": status,
                            "startedAt": r.started_at,
                        });
                        if let Some(detail) = detail {
                            job["detail"] = json!(detail);
                        }
                        if let Some(ended) = r.ended_at {
                            job["finishedAt"] = json!(ended);
                        }
                        if !r.prompt.is_empty() {
                            job["prompt"] = json!(r.prompt);
                        }
                        // 最近入站消息摘要(对等互发呈现:通知不进转录,
                        // 任务面板行副行承担可见性)
                        if let Some(msg) = &r.last_message {
                            job["lastMessage"] = json!(msg);
                        }
                        job
                    }));
                }
                None => {
                    sources.remove(parent_id);
                }
            }
        }
        {
            let mut sources = self.shell_job_sources.lock_recover();
            match sources.get(parent_id).and_then(|w| w.upgrade()) {
                Some(registry) => {
                    alive = true;
                    // 谱系先行(jobs_sources 锁与 shell 锁不嵌套):shell
                    // 行只带本谱系的 owner(父自身 + 驻留子)与无主记录
                    let lineage = self.job_lineage(parent_id);
                    jobs.extend(Self::shell_job_rows(&registry, &lineage));
                }
                None => {
                    sources.remove(parent_id);
                }
            }
        }
        alive.then_some(jobs)
    }

    /// 父会话的任务谱系:父自身 + 其驻留子会话 id(单注册表下 shell
    /// job 的 owner 归属判定;子 job 由此归入父帧,任务条呈全谱系)
    fn job_lineage(&self, parent_id: &str) -> std::collections::HashSet<String> {
        let mut set: std::collections::HashSet<String> =
            std::iter::once(parent_id.to_string()).collect();
        if let Some(registry) = self
            .jobs_sources
            .lock_recover()
            .get(parent_id)
            .and_then(|w| w.upgrade())
        {
            set.extend(
                registry
                    .background_records()
                    .iter()
                    .map(|r| r.session_id.clone()),
            );
        }
        set
    }

    /// shell job 注册表记录 → SessionJob 行(id 加 job- 前缀防与
    /// 子会话槽位 id 撞名;done→completed、stopped→killed 映射与
    /// 子代理侧对齐)。谱系外 owner 的记录不出行(他会的任务)
    fn shell_job_rows(
        registry: &liuma_tools::JobsRegistry,
        lineage: &std::collections::HashSet<String>,
    ) -> Vec<Value> {
        let records = registry.lock().unwrap_or_else(|p| p.into_inner());
        records
            .iter()
            .filter(|r| r.owner.is_empty() || lineage.contains(&r.owner))
            .map(|r| {
                let status = match r.status.as_str() {
                    "running" => "running",
                    "done" => "completed",
                    "stopped" => "killed",
                    _ => "failed",
                };
                let mut job = json!({
                    "id": format!("job-{}", r.id),
                    "kind": "shell",
                    "label": r.command,
                    "status": status,
                    "owner": r.owner,
                    "startedAt": r.started_at,
                });
                if let Some(ended) = r.ended_at {
                    job["finishedAt"] = json!(ended);
                }
                job
            })
            .collect()
    }

    /// mux 流开基线:附着会话 subscribed + 队列快照 + 控制终态
    /// (plan/mode)+ 未决问题重放(同 rpcId)。队列基线紧跟 subscribed
    /// (客户端在 subscribed 时清旧代,基线随后替换)。控制终态兜住
    /// 丢段:Lagged 重同步拿不到直播回声帧,终态帧让 mode 收敛
    /// (锁中毒恢复:缺席基线会让中毒会话从重同步里整体消失)。
    pub fn mux_baseline(&self) -> Vec<ServerRequest> {
        let mut out = Vec::new();
        let mut ids: Vec<(String, u64)> = {
            let slots = self.sessions.read_recover();
            slots
                .iter()
                .filter_map(|(id, s)| {
                    let inner = s.inner.get()?;
                    let last_seq = inner.log.lock_recover().high_water();
                    Some((id.clone(), last_seq))
                })
                .collect()
        };
        ids.sort();
        for (id, last_seq) in ids {
            let provider = self.route_info(&id);
            out.push(frame(
                "session/subscribed",
                serde_json::to_value(SubscribedFrame {
                    session_id: id.clone(),
                    last_seq,
                })
                .unwrap_or(Value::Null),
            ));
            let slots = self.sessions.read_recover();
            if let Some(inner) = slots.get(&id).and_then(|s| s.inner.get()) {
                // 队列基线:非空才发(空队列由 subscribed 清旧代表达)
                if !queue_items(inner).is_empty() {
                    out.push(queue_frame(&id, inner));
                }
                // 控制终态:有 mode 落档才发(无 = 从未切过,客户端
                // 默认 standard 即正确)
                if let Some(f) = mode_terminal_frame(&provider, &inner.log, &id) {
                    out.push(f);
                }
                // 后台任务清单基线 = 纯活体快照(子代理 + shell 合并):
                // 重连/重订阅后任务条由基线恢复;不重放日志历史行,
                // 注册表不跨进程存活,重启后基线为空
                if let Some(jobs) = self.jobs_snapshot(&id)
                    && !jobs.is_empty()
                {
                    out.push(frame(
                        "session/jobs",
                        json!({ "sessionId": id, "jobs": jobs }),
                    ));
                }
            }
        }
        for pending in self.pending.lock_recover().values() {
            out.push(pending.frame.clone());
        }
        out
    }

    /// host 流重同步基线:丢段后可自愈的帧。workspace 清单变更通知幂等
    /// (客户端重拉一次),补发覆盖 Lagged 窗口;session-status 不补,
    /// 丢一条运行态由下一次 jobs 帧覆盖。
    pub fn host_baseline(&self) -> Vec<ServerRequest> {
        vec![frame("host/workspace-changed", json!({}))]
    }

    /// 附着会话数(host.describe)
    pub fn attached_count(&self) -> usize {
        self.sessions
            .read_recover()
            .values()
            .filter(|s| s.inner.get().is_some())
            .count()
    }

    /// workspace.list 响应值(默认 + 添加的工作区)
    pub fn workspace_view(&self) -> Value {
        let now = iso8601(now_ms());
        let attached: Vec<String> = self.sessions.read_recover().keys().cloned().collect();
        let items: Vec<Value> = self
            .workspace_names()
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                // 不变式:名字与索引同源于一张工作区表,查得必中
                #[allow(clippy::expect_used)]
                let ws = self.workspace_of(&name).expect("workspace_names 与表一致");
                let ids: Vec<String> = attached
                    .iter()
                    .filter(|id| match id.split_once('/') {
                        Some((prefix, _)) => prefix == name,
                        None => i == 0,
                    })
                    .cloned()
                    .collect();
                json!({
                    "workspaceId": name,
                    "path": ws.display().to_string(),
                    "title": self.workspace_title(&name),
                    "sessionIds": ids,
                    "createdAt": now,
                    "updatedAt": now,
                })
            })
            .collect();
        json!({
            "items": items,
            "archivedSessionIds": [],
        })
    }

    /// respond:按 rpcId 路由未决问题应答
    pub fn respond(self: &Arc<Self>, rpc_id: &str, result: &RpcResult) -> RespondReceipt {
        // 迟到应答的锁外后续(steer + 落档 + resolved):pending 锁内只
        // remove/放回,Job 派发与日志广播不持锁(锁序与 pump_loop 隔离)
        let mut late: Option<LateAskAnswer> = None;
        let receipt = {
            let mut pending = self.pending.lock_recover();
            let Some(p) = pending.remove(rpc_id) else {
                return RespondReceipt {
                    accepted: false,
                    reason: Some("not-pending".into()),
                };
            };
            let PendingInteraction { kind, frame } = p;
            // ask_user_question 应答(answer_tx = 工具结果 JSON 文本)
            match kind {
                PendingKind::Ask { tx } => {
                    let text = match result {
                        RpcResult::Ok(value) => {
                            // {sessionId, answer:{answers:[{id, selected[], custom?}]}}
                            let flags = multi_select_flags(&frame);
                            match encode_answers(value, &flags) {
                                Ok(t) => t,
                                Err(e) => {
                                    // 形状不符 = 拒答,不重复挂起。裁决同时回给工具:
                                    // 只丢 tx 会让模型看到笼统的「未被应答」,把
                                    // 「哪一项形状不合法」这类可诊断的拒绝伪装成
                                    // 用户没答
                                    let _ = tx.send(Err(e.clone()));
                                    return RespondReceipt {
                                        accepted: false,
                                        reason: Some(e),
                                    };
                                }
                            }
                        }
                        RpcResult::Err(_) => {
                            // 用户取消(桌面 ✕/放弃):点名文案必须送进工具结果。
                            // 只丢 tx 会让模型看到笼统的「未被应答」,把「用户明确
                            // 取消」伪装成没作答,进而当作默许推进(真机事故)
                            let _ = tx.send(Err(ASK_USER_CANCELLED.to_string()));
                            return RespondReceipt {
                                accepted: false,
                                reason: Some("cancelled".into()),
                            };
                        }
                    };
                    if tx.send(Ok(text)).is_err() {
                        return RespondReceipt {
                            accepted: false,
                            reason: Some("bad-response".into()),
                        };
                    }
                    RespondReceipt {
                        accepted: true,
                        reason: None,
                    }
                }
                // ask 超时后的迟到应答:原 tool-call 已回填 pending 结果,答案
                // 经 steer 通道(notice)注入后续 step。形状拒 = 条目放回保持
                // 可答;Err(取消)不可受理——continued 无取消路径
                PendingKind::AskContinued { questions, call_id } => match result {
                    RpcResult::Ok(value) => {
                        let flags: HashMap<String, bool> = questions
                            .iter()
                            .map(|q| (q.id.clone(), q.multi_select))
                            .collect();
                        match encode_answers(value, &flags) {
                            Ok(_) => {
                                late = Some(LateAskAnswer {
                                    questions,
                                    call_id,
                                    answers: value["answer"]["answers"].clone(),
                                    frame,
                                });
                                RespondReceipt {
                                    accepted: true,
                                    reason: None,
                                }
                            }
                            Err(e) => {
                                pending.insert(
                                    rpc_id.to_string(),
                                    PendingInteraction {
                                        kind: PendingKind::AskContinued { questions, call_id },
                                        frame,
                                    },
                                );
                                RespondReceipt {
                                    accepted: false,
                                    reason: Some(e),
                                }
                            }
                        }
                    }
                    RpcResult::Err(_) => {
                        pending.insert(
                            rpc_id.to_string(),
                            PendingInteraction {
                                kind: PendingKind::AskContinued { questions, call_id },
                                frame,
                            },
                        );
                        RespondReceipt {
                            accepted: false,
                            reason: Some("not-cancellable".into()),
                        }
                    }
                },
                // 沙箱升级审批应答(approved = allow-once / false = rejected)
                PendingKind::Approval { tx, .. } => {
                    let outcome = match result {
                        RpcResult::Ok(value) => {
                            if value["answer"]["approved"].as_bool() == Some(true) {
                                liuma_tools::ApprovalOutcome::AllowedOnce
                            } else {
                                liuma_tools::ApprovalOutcome::Rejected
                            }
                        }
                        RpcResult::Err(_) => liuma_tools::ApprovalOutcome::Cancelled,
                    };
                    if tx.send(outcome).is_err() {
                        return RespondReceipt {
                            accepted: false,
                            reason: Some("bad-response".into()),
                        };
                    }
                    RespondReceipt {
                        accepted: true,
                        reason: None,
                    }
                }
                // plan 审批应答(tx = QuestionAnswer 三元)
                PendingKind::Plan { approve_label, tx } => {
                    let answer = match result {
                        RpcResult::Ok(value) => {
                            // {sessionId, answer:{answers:[{id, selected[], custom?}]}}
                            let answers = value["answer"]["answers"].as_array();
                            let approve = answers.is_some_and(|answers| {
                                answers.iter().any(|a| {
                                    a["selected"].as_array().is_some_and(|labels| {
                                        labels
                                            .iter()
                                            .any(|l| l.as_str() == Some(approve_label.as_str()))
                                    })
                                })
                            });
                            if approve {
                                QuestionAnswer::Approve
                            } else {
                                // 反馈取应答项 custom(「否,并告诉它应该如何做不同」
                                // 的行内输入;「跳过」不带 custom,空串视同无)
                                let feedback = answers.and_then(|answers| {
                                    answers
                                        .iter()
                                        .find_map(|a| a["custom"].as_str().map(str::to_owned))
                                });
                                QuestionAnswer::Decline {
                                    feedback: feedback.filter(|t| !t.trim().is_empty()),
                                }
                            }
                        }
                        RpcResult::Err(_) => QuestionAnswer::Cancel,
                    };
                    if tx.send(answer).is_err() {
                        return RespondReceipt {
                            accepted: false,
                            reason: Some("bad-response".into()),
                        };
                    }
                    RespondReceipt {
                        accepted: true,
                        reason: None,
                    }
                }
            }
        };
        if let Some(l) = late {
            self.deliver_late_ask_answer(rpc_id, l);
        }
        receipt
    }

    /// 迟到应答投递:answer_to_pending_question steer(notice)+ 落档
    /// ask/answered{late} + resolved(answered-late)。模型在后续 step 以
    /// 用户消息身份收到答案(与子代理结算通知同一通道)
    fn deliver_late_ask_answer(self: &Arc<Self>, rpc_id: &str, l: LateAskAnswer) {
        let Some(session_id) = l.frame.payload["sessionId"].as_str() else {
            return;
        };
        let session_id = session_id.to_string();
        let Ok(slot) = self.attach(&session_id) else {
            return;
        };
        let Ok(inner) = slot.inner() else {
            return;
        };
        let call_key = (!l.call_id.is_empty()).then_some(l.call_id.as_str());
        let text = serde_json::to_string(&json!({
            "kind": "answer_to_pending_question",
            "tool": "ask_user_question",
            "callId": l.call_id,
            "questions": liuma_tools::ask_question::questions_to_event_json(&l.questions),
            "answers": l.answers,
        }))
        .unwrap_or_default();
        let _ = inner.queue_tx.send(Job::Notice {
            id: format!("ask-answer-{rpc_id}"),
            source: json!({ "kind": "ask-answer", "callId": l.call_id, "outcome": "answered" }),
            text,
        });
        let provider = self.route_info(&session_id);
        ask_settle(
            &inner.log,
            &provider,
            &session_id,
            &self.mux,
            liuma_tools::ask_question::ask_answered_envelope(
                rpc_id,
                call_key,
                Some(&l.answers),
                true,
                now_ms() as i64,
            ),
        );
        let _ = self.mux.send(frame(
            "question/resolved",
            serde_json::to_value(QuestionResolvedFrame {
                session_id,
                question_rpc_id: rpc_id.to_string(),
                outcome: "answered-late".into(),
            })
            .unwrap_or(Value::Null),
        ));
    }
}

/// 迟到应答载荷(respond 的 AskContinued 臂在锁外投递)
struct LateAskAnswer {
    questions: Vec<liuma_tools::QuestionItem>,
    call_id: String,
    answers: Value,
    /// 原问询帧(sessionId/重放形状取自其载荷)
    frame: ServerRequest,
}

/// plan 评审问询的批准选项 label(应答判别键;桌面审批卡回带同值)
const PLAN_APPROVE_LABEL: &str = "批准";

/// ask_user_question 用户取消文案(应答 Err 经 tx 送进工具结果,模型逐字
/// 看到)。要点:点名取消、否认同意/推荐项、禁止代答推进、停止等待指示。
const ASK_USER_CANCELLED: &str = "用户已取消 ask_user_question:这不是同意,也不代表选择了任何推荐项。不得代替用户作答或推进该决策,应停止并等待用户的明确指示。";

/// ask 超时 pending 结果的 message 字段(模型逐字看到)。要点:pending ≠
/// 跳过、继续独立工作、用户仍可答(回复形状写明)、不得视为许可。
const ASK_TIMED_OUT_NOTICE: &str = "超时前未收到用户应答。这是 pending,不是跳过作答:请继续有用的独立工作。用户仍可作答,其回复将是以 answer_to_pending_question 标识、携带本 callId 与原始问题的用户消息。不得将此视为许可。";

/// 计划评审问询帧(live in-turn 与冷恢复 re-ask 同一形状)。
/// 桌面按 intent.kind=plan-review 窄化成计划审批卡(两步制)。
fn plan_question_frame(session_id: &str, rpc_id: &str, plan: &str) -> ServerRequest {
    let request = QuestionRequestedFrame {
        session_id: session_id.into(),
        questions: vec![Question {
            id: "plan".into(),
            question: "批准该计划并退出计划模式?".into(),
            header: Some("计划待审".into()),
            detail: Some(plan.to_string()),
            options: Some(vec![
                QuestionOption {
                    label: PLAN_APPROVE_LABEL.into(),
                    description: Some("离开计划模式;计划从下一步开始执行".into()),
                },
                QuestionOption {
                    label: "拒绝".into(),
                    description: Some("留在计划模式;反馈会回传给模型".into()),
                },
            ]),
            multi_select: Some(false),
            intent: Some(json!({ "kind": "plan-review", "approve": PLAN_APPROVE_LABEL })),
            data: None,
        }],
        call_id: None,
        state: None,
        deadline_ms: None,
    };
    ServerRequest {
        r#type: "server-request".into(),
        rpc_id: rpc_id.into(),
        method: "question/requested".into(),
        payload: serde_json::to_value(&request).unwrap_or(Value::Null),
    }
}

/// 计划审批问题生命周期(冷恢复 re-ask):发问 → 等待应答 → 批准/拒绝 →
/// resolved。live 路径在 turn 内经 [`AppHost::review_plan`] 阻塞评审,
/// 此函数只服务驱动启动时的「崩溃时评审未收口」恢复。
/// session 由 worker 持有并借用——所有写入同任务。
async fn plan_question(
    host: &Arc<AppHost>,
    session: &mut AnySession,
    session_id: &str,
    plan: String,
) -> PlanReviewOutcome {
    let rpc_id = Uuid::new_v4().to_string();
    let request_frame = plan_question_frame(session_id, &rpc_id, &plan);
    let (tx, rx) = oneshot::channel();
    host.pending.lock_recover().insert(
        rpc_id.clone(),
        PendingInteraction {
            kind: PendingKind::Plan {
                approve_label: PLAN_APPROVE_LABEL.into(),
                tx,
            },
            frame: request_frame.clone(),
        },
    );
    let _ = host.mux.send(request_frame);

    let (outcome, frame_outcome): (PlanReviewOutcome, &str) = match rx.await {
        Ok(QuestionAnswer::Approve) => {
            let _ = session
                .session_event("plan/approved", json!({ "plan": plan }))
                .and_then(|_| session.session_event("session/mode", json!({ "mode": "standard" })));
            (PlanReviewOutcome::Approved, "approved")
        }
        Ok(QuestionAnswer::Decline { feedback }) => {
            // 拒绝留在 plan 模式:反馈经引导轮直送模型修订重提,
            // 不切 standard(空白反馈不入档——与 plan_envelope 语义一致)
            let mut data = json!({ "plan": plan });
            if let Some(fb) = feedback.as_deref().filter(|t| !t.trim().is_empty()) {
                data["feedback"] = json!(fb);
            }
            let _ = session.session_event("plan/declined", data);
            (PlanReviewOutcome::Declined { feedback }, "declined")
        }
        Ok(QuestionAnswer::Cancel) | Err(_) => {
            // 落取消事件:pending_plan() 判定依赖「submitted 后无终局」
            // ——不落事件则取消后仍视为待批,驱动会重复发问
            let _ = session.session_event("plan/cancelled", json!({ "plan": plan }));
            (PlanReviewOutcome::Cancelled, "cancelled")
        }
    };
    host.pending.lock_recover().remove(&rpc_id);
    let _ = host.mux.send(frame(
        "question/resolved",
        serde_json::to_value(QuestionResolvedFrame {
            session_id: session_id.into(),
            question_rpc_id: rpc_id,
            outcome: frame_outcome.into(),
        })
        .unwrap_or(Value::Null),
    ));
    outcome
}

/// ask 冷恢复 re-ask:未决问答重新挂回 pending 为 Continued(新 rpc_id、
/// callId 继承原 tool 行)。不等待、无守卫——原 turn 已死,应答走 steer
/// (respond 的 AskContinued 臂 → notice 投递)。
fn re_ask_continued(
    host: &Arc<AppHost>,
    inner: &SlotInner,
    session_id: &str,
    entry: liuma_tools::ask_question::PendingAskEntry,
) {
    let rpc_id = Uuid::now_v7().to_string();
    let call_key = entry.call_id.clone();
    let frame_questions: Vec<Question> = entry
        .questions
        .iter()
        .map(|q| Question {
            id: q.id.clone(),
            question: q.question.clone(),
            header: q.header.clone(),
            detail: None,
            options: Some(
                q.options
                    .iter()
                    .map(|o| QuestionOption {
                        label: o.label.clone(),
                        description: o.description.clone(),
                    })
                    .collect(),
            ),
            multi_select: Some(q.multi_select),
            intent: None,
            data: None,
        })
        .collect();
    let request = QuestionRequestedFrame {
        session_id: session_id.into(),
        questions: frame_questions,
        call_id: call_key.clone(),
        state: Some("continued".into()),
        deadline_ms: None,
    };
    let request_frame = ServerRequest {
        r#type: "server-request".into(),
        rpc_id: rpc_id.clone(),
        method: "question/requested".into(),
        payload: serde_json::to_value(&request).unwrap_or(Value::Null),
    };
    host.pending.lock_recover().insert(
        rpc_id.clone(),
        PendingInteraction {
            kind: PendingKind::AskContinued {
                questions: entry.questions.clone(),
                call_id: entry.call_id.unwrap_or_default(),
            },
            frame: request_frame.clone(),
        },
    );
    let _ = host.mux.send(request_frame);
    // 落新一轮 requested(与冷恢复终局判定对账:pending_asks 按 callId
    // 折叠,本条目在应答/取消前保持未决,重启可再次恢复)
    ask_settle(
        &inner.log,
        &host.route_info(session_id),
        session_id,
        &host.mux,
        liuma_tools::ask_question::ask_requested_envelope(
            &rpc_id,
            call_key.as_deref(),
            &entry.questions,
            entry.timeout_sec,
            now_ms() as i64,
        ),
    );
}

/// 评审 pending 守卫:port future 被丢弃(turn 硬中断)→ 清 pending +
/// plan/cancelled 收口 + resolved 帧——live 评审路径不复制 ask 通道的
/// 悬挂缺陷(照 ApprovalGuard 形态)
struct PlanReviewGuard {
    host: Arc<AppHost>,
    session_id: String,
    rpc_id: String,
    plan: String,
    log: Arc<Mutex<EventLog>>,
    provider: ProviderInfo,
    /// 正常路径置 true(drop 不再收口)
    disarmed: bool,
}

impl Drop for PlanReviewGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        self.host.pending.lock_recover().remove(&self.rpc_id);
        let seq = splice_event(
            &self.log,
            liuma_plan::plan_envelope("plan/cancelled", &self.plan, None, now_ms() as i64),
        );
        if let Some(seq) = seq {
            broadcast_event(
                &self.provider,
                &self.log,
                &self.session_id,
                &self.host.mux,
                Some(seq),
            );
        }
        let _ = self.host.mux.send(frame(
            "question/resolved",
            serde_json::to_value(QuestionResolvedFrame {
                session_id: self.session_id.clone(),
                question_rpc_id: self.rpc_id.clone(),
                outcome: "cancelled".into(),
            })
            .unwrap_or(Value::Null),
        ));
    }
}

/// 「去聊天里说」引导轮文案(冷恢复取消审批;宿主注入,非用户原文)
const PLAN_CANCEL_GUIDE: &str = "用户取消了计划审批,想在聊天里继续讨论。请简短确认已停止执行该计划,并邀请用户直接说明要调整的方向;不要重复输出计划全文。";

/// ask 终局/相位事件落档 + 回声(requested 由 ask_questions 直呼同对)。
/// 落档失败不阻断既有收口路径(事件是行状态机/冷恢复的事实源,尽最大努力)
fn ask_settle(
    log: &Arc<Mutex<EventLog>>,
    provider: &ProviderInfo,
    session_id: &str,
    mux: &broadcast::Sender<ServerRequest>,
    ev: EventEnvelope,
) {
    if let Some(seq) = splice_event(log, ev) {
        broadcast_event(provider, log, session_id, mux, Some(seq));
    }
}

/// ask pending 守卫:port future 被丢弃(turn 硬中断)→ 清 pending +
/// ask/cancelled 收口 + resolved 帧(照 PlanReviewGuard 形态;仅护 live
/// 等待态——超时转 Continued 后无 turn 归属,不设守卫)
struct AskGuard {
    host: Arc<AppHost>,
    session_id: String,
    rpc_id: String,
    call_id: Option<String>,
    log: Arc<Mutex<EventLog>>,
    provider: ProviderInfo,
    /// 正常路径置 true(drop 不再收口)
    disarmed: bool,
}

impl Drop for AskGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        self.host.pending.lock_recover().remove(&self.rpc_id);
        ask_settle(
            &self.log,
            &self.provider,
            &self.session_id,
            &self.host.mux,
            liuma_tools::ask_question::ask_terminal_envelope(
                "ask/cancelled",
                &self.rpc_id,
                self.call_id.as_deref(),
                now_ms() as i64,
            ),
        );
        let _ = self.host.mux.send(frame(
            "question/resolved",
            serde_json::to_value(QuestionResolvedFrame {
                session_id: self.session_id.clone(),
                question_rpc_id: self.rpc_id.clone(),
                outcome: "cancelled".into(),
            })
            .unwrap_or(Value::Null),
        ));
    }
}

/// 批准引导轮文案(冷恢复批准:原 turn 已死,无工具结果可回填,经队列
/// 注入驱动模型即刻开工)
const PLAN_APPROVED_GUIDE: &str =
    "用户已批准该计划。请开始执行:按计划逐步实施,边做边简要汇报进展。";

/// 拒绝带反馈的引导轮文案:修改意见直送模型(冷恢复路径;live 路径
/// 反馈经工具错误结果回传,不走引导轮)
fn plan_decline_guide(feedback: &str) -> String {
    format!(
        "用户拒绝了该计划,并说明了希望的不同做法:{feedback}\n请根据该反馈调整方案继续;不要重复输出计划全文。"
    )
}

/// 拒绝无反馈的引导轮文案(冷恢复:用户仅点「拒绝」未留话)
const PLAN_DECLINE_NO_FEEDBACK_GUIDE: &str =
    "用户拒绝了该计划,留在计划模式。请修订方案后重新提交审批;不要重复输出计划全文。";

/// 审批终局引导轮注入(队列 pending 追加,泵 splice 落档 + 唤醒驱动):
/// 取消与「拒绝+反馈」共用同一机制
fn inject_plan_guide_turn(session_id: &str, inner: &SlotInner, host: &Arc<AppHost>, guide: &str) {
    let gid = format!("s-guide-{}", Uuid::now_v7().simple());
    let mut q = inner.qs.lock_recover();
    let at = q.pending.len();
    q.pending.push_back(PendingItem {
        id: gid.clone(),
        text: guide.into(),
        images: vec![],
        files: vec![],
        contexts: vec![],
    });
    drop(q);
    let rec = SpliceRecord {
        target: "next-turn",
        start: at,
        removed: 0,
        inserted: vec![SpliceItem {
            id: gid,
            text: guide.into(),
            images: vec![],
            files: vec![],
            source: None,
        }],
    };
    commit_splice(&inner.log, &rec);
    inner.wake.notify_one();
    let _ = host.mux.send(queue_frame(session_id, inner));
}

/// 队列帧 items:待运行(queued)+ 中途输入(steering)条目。
/// 权威瞬态快照(session/queue 帧;消息形状 = 客方 Message)
fn queue_items(inner: &SlotInner) -> Vec<Value> {
    let qs = inner.qs.lock_recover();
    let mut items = Vec::new();
    // 客方 Message 形状恒为块数组(附件在前文本在后;纯文本包 text 块)
    let frame_content = |text: &str,
                         images: &[liuma_attachment::ImageAttachmentRef],
                         files: &[liuma_attachment::FileAttachmentRef]| {
        if images.is_empty() && files.is_empty() {
            json!([ { "type": "text", "text": text } ])
        } else {
            liuma_attachment::message_content(text, images, files)
        }
    };
    for p in &qs.pending {
        items.push(json!({
            "id": p.id,
            "placement": "queued",
            "message": {
                "id": p.id,
                "role": "user",
                "content": frame_content(&p.text, &p.images, &p.files),
                "source": { "kind": "user" },
            },
        }));
    }
    for s in qs.steer.lock_recover().iter() {
        // 通知条目不下发队列帧:子代理结算/回发与 shell job 结算通知在
        // 认领前短暂驻留 steer,队列条/steer 伪行不闪现通知,呈现只剩
        // 消息落档后的通知卡一路(与桌面投影 user/message 分流的
        // notice kind 清单保持一致)
        if s.source
            .as_ref()
            .and_then(|v| v["kind"].as_str())
            .is_some_and(|k| {
                matches!(
                    k,
                    "subagent-settled" | "subagent-message" | "shell-job-settled" | "ask-answer"
                )
            })
        {
            continue;
        }
        items.push(json!({
            "id": s.id,
            "placement": "steering",
            "message": {
                "id": s.id,
                "role": "user",
                "content": frame_content(&s.text, &s.images, &s.files),
                "source": { "kind": "user" },
            },
        }));
    }
    items
}

/// session/queue 帧(每次变更广播;基线在 subscribed 之后同一流下发)
fn queue_frame(session_id: &str, inner: &SlotInner) -> ServerRequest {
    frame(
        "session/queue",
        json!({ "sessionId": session_id, "items": queue_items(inner) }),
    )
}

/// splice 插入条目(id + 文本 + 可选图片引用)
#[derive(Debug, Clone)]
struct SpliceItem {
    /// 持久消息 id
    id: String,
    /// 文本内容
    text: String,
    /// 图片附件(持久引用)
    images: Vec<liuma_attachment::ImageAttachmentRef>,
    /// 文件附件(持久引用)
    files: Vec<liuma_attachment::FileAttachmentRef>,
    /// 来源染色(None = 用户输入。结算通知等宿主注入经 splice 持久化,
    /// 冷重放须恢复,否则重开后的通知失去染色)
    source: Option<Value>,
}

/// 队列 splice 落档记录(泵侧变更 → `agent/inbox/spliced` 载荷)
#[derive(Debug)]
struct SpliceRecord {
    /// 目标清单(next-turn / next-step)
    target: &'static str,
    /// 插入位置(重放语义:先删 removed 条,再于 start 起逐条插入)
    start: usize,
    /// 删除条数
    removed: usize,
    /// 插入条目
    inserted: Vec<SpliceItem>,
}

impl SpliceRecord {
    /// 事件载荷(inserted 条目形状 {id, content[, images]} 与
    /// translate / replay_inbox 的读取面一致)
    fn payload(&self) -> Value {
        json!({
            "target": self.target,
            "start": self.start,
            "removedCount": self.removed,
            "inserted": self
                .inserted
                .iter()
                .map(|i| {
                    liuma_attachment::splice_item(
                        i.id.clone(),
                        i.text.clone(),
                        &i.images,
                        &i.files,
                        i.source.as_ref(),
                    )
                })
                .collect::<Vec<_>>(),
        })
    }
}

/// 冷加载修夏:扫描「有 tool/call 无配对
/// result」的悬挂调用,补写 isError 的合成 tool/result;turn 仍开着则
/// 再补 turn/end(cancelled 收口)。应用重启会杀掉挂起问答/工具所在的
/// turn 任务,日志只剩裸 tool/call——不修夏则桌面投影永挂 Running、
/// 轨迹台账无结果列、问题卡丢失。
/// 合成 result 显式 `success:false`(translate 缺省当 true)、`call` 填
/// tool/call 的 seq(桌面配对只认 seq)、`id` 按前一 assistant/message
/// tool_calls 的 name+顺序取(容忍空串,engine 同规则)。占位文案复用
/// 派生层常量,模型视角与旧派生占位一致。
/// 幂等:修夏后调用均有 result、turn 均闭合,再跑零追加。
/// 只在 attach 冷路径调用(此刻 pump/driver 未 spawn,单写者)。
fn repair_dangling_calls(log: &Arc<Mutex<EventLog>>) {
    // 单临界区内「扫描 + 追加」:与引擎 commit / splice / goal_commit 互斥。
    // 恢复式取锁:中毒也取回原值修夏(此前 .ok() 在中毒时静默跳过,
    // 悬空 tool/call 与未闭合回合留在日志里不修)
    let mut l = log.lock_recover();
    let mut turn_open = false;
    // 最近 assistant/message 的 (已用, provider id, name)
    let mut last_tools: Vec<(bool, String, String)> = Vec::new();
    let mut open_calls: Vec<(u64, String)> = Vec::new(); // (tool/call seq, provider id)
    l.for_each(|ev| match ev.r#type.as_str() {
        "turn/start" => turn_open = true,
        "turn/end" | "turn/error" => turn_open = false,
        "assistant/message" => {
            last_tools = ev
                .data
                .get("tool_calls")
                .and_then(|v| v.as_array())
                .map(|calls| {
                    calls
                        .iter()
                        .map(|c| {
                            (
                                false,
                                c.get("id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                c.get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        "tool/call" => {
            let name = ev.data.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let id = last_tools
                .iter_mut()
                .find(|(used, _, n)| !*used && n == name)
                .map(|(used, id, _)| {
                    *used = true;
                    id.clone()
                })
                .unwrap_or_default();
            open_calls.push((ev.seq, id));
        }
        "tool/result" => {
            if let Some(call) = ev.data.get("call").and_then(|v| v.as_u64()) {
                open_calls.retain(|(seq, _)| *seq != call);
            }
        }
        _ => {}
    });
    if open_calls.is_empty() && !turn_open {
        return;
    }
    for (seq, id) in open_calls {
        let ev = EventEnvelope::new(
            "tool/result",
            now_ms() as i64,
            serde_json::json!({
                "call": seq,
                "id": id,
                "output": liuma_session::events::DANGLING_TOOL_PLACEHOLDER,
                "success": false,
            }),
        );
        let _ = l.append(ev);
    }
    if turn_open {
        let ev = EventEnvelope::new(
            "turn/end",
            now_ms() as i64,
            serde_json::json!({ "cancelled": "session-restart" }),
        );
        let _ = l.append(ev);
    }
}

/// 持久化汇形态(装配进 EventLog,在调用方日志锁内执行;锁内只做
/// 小缓冲写+flush)
type DurabilitySinkFn = Box<dyn Fn(&EventEnvelope) -> Result<(), String> + Send>;

/// 持久化汇构造:信封 → 该槽 JsonlBackend 追加
fn durability_sink(backend: liuma_host::JsonlBackend) -> DurabilitySinkFn {
    Box::new(move |ev| backend.append(ev).map_err(|e| e.to_string()))
}

/// 提交 splice 事件(锁内定 seq + 经持久化汇落盘,原子)。持久化失败
/// 仅 stderr——内存队列态仍是权威,失败降级为瞬态队列(旧行为),
/// 不阻断提交
fn commit_splice(log: &Arc<Mutex<EventLog>>, rec: &SpliceRecord) {
    let ev = EventEnvelope::new("agent/inbox/spliced", now_ms() as i64, rec.payload());
    if let Err(e) = log.lock_recover().append(ev) {
        error!("[liuma-core] splice 落档失败: {e}");
    }
}

/// 冷重放:折叠 `agent/inbox/spliced` 重建未消费队列(入队/编辑携带
/// inserted,认领/移除只携带 removedCount)。start/removedCount 越界
/// 防御性截断——日志损坏不留 panic 面
fn replay_inbox(log: &EventLog) -> (VecDeque<PendingItem>, VecDeque<SteerInput>) {
    // 认领消费判定:user/message 是 next-step 条目的终态。next-step 条
    // 目存在双入账路径——队列转存(steer 动作/通知泵侧插入)与引擎
    // step 边界的 enqueue/dequeue 对——后者只销自己的账,前者的插入
    // 无对应移除。折叠时按 id 剔除已被 user/message 落档的条目,否则
    // 重启后 replay 复活已消费条目:幽灵「待投递」气泡 + 消息二次投
    // 递。位置语义不变:剔除发生在位置折叠之后,不扰动其余条目定位。
    let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut next_turn: Vec<SpliceItem> = Vec::new();
    let mut next_step: Vec<SpliceItem> = Vec::new();
    // 单遍借用扫(claimed 收集与 splice 折叠同一遍,零物化)
    log.for_each(|ev| {
        if ev.r#type == "user/message" {
            if let Some(id) = ev.data["id"].as_str() {
                claimed.insert(id.to_string());
            }
            return;
        }
        if ev.r#type != "agent/inbox/spliced" {
            return;
        }
        let list = match ev.data["target"].as_str() {
            Some("next-step") => &mut next_step,
            Some("next-turn") => &mut next_turn,
            _ => return,
        };
        let start = ev.data["start"].as_u64().unwrap_or(0) as usize;
        let removed = ev.data["removedCount"].as_u64().unwrap_or(0) as usize;
        let start = start.min(list.len());
        let end = (start + removed).min(list.len());
        list.drain(start..end);
        for (i, m) in ev.data["inserted"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let item = splice_item_from_event(m);
            let at = (start + i).min(list.len());
            list.insert(at, item);
        }
    });
    next_step.retain(|i| !claimed.contains(&i.id));
    (
        next_turn
            .into_iter()
            .map(|i| PendingItem {
                id: i.id,
                text: i.text,
                images: i.images,
                files: i.files,
                contexts: Vec::new(),
            })
            .collect(),
        next_step
            .into_iter()
            .map(|i| SteerInput {
                id: i.id,
                text: i.text,
                images: i.images,
                files: i.files,
                source: i.source,
            })
            .collect(),
    )
}

/// 从一段会话日志文本收集图片引用(user/message 块数组 + splice
/// inserted.images;按 attachment_id 去重——导出 media 条目共用)
fn collect_image_refs(text: &str, out: &mut Vec<liuma_attachment::ImageAttachmentRef>) {
    let mut seen_ids: Vec<String> = out.iter().map(|r| r.attachment_id.clone()).collect();
    for line in text.lines() {
        let Ok(ev) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let mut candidates: Vec<Value> = liuma_attachment::image_blocks(&ev["data"]["content"]);
        if let Some(inserted) = ev["data"]["inserted"].as_array() {
            for m in inserted {
                if let Some(images) = m["images"].as_array() {
                    candidates.extend(images.iter().cloned());
                }
            }
        }
        // splice images 是裸 ref(非 image 块);双形状兼容
        for c in candidates {
            let block = if c["type"].as_str() == Some("image") {
                c
            } else {
                json!({ "type": "image", "attachment": c })
            };
            if let Some(r) = liuma_attachment::ImageAttachmentRef::from_block(&block)
                && !seen_ids.contains(&r.attachment_id)
            {
                seen_ids.push(r.attachment_id.clone());
                out.push(r);
            }
        }
    }
}

/// splice inserted 条目解析({id, content[, images][, files]};旧日志无
/// 附件键 = 纯文本条目,形状不判错)
fn splice_item_from_event(m: &Value) -> SpliceItem {
    SpliceItem {
        id: m["id"].as_str().unwrap_or_default().to_string(),
        text: m["content"].as_str().unwrap_or_default().to_string(),
        images: m["images"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| serde_json::from_value(r.clone()).ok())
                    .collect()
            })
            .unwrap_or_default(),
        files: m["files"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| serde_json::from_value(r.clone()).ok())
                    .collect()
            })
            .unwrap_or_default(),
        source: m.get("source").filter(|s| s.is_object()).cloned(),
    }
}

/// 队列条目变更(QueueAction:edit / remove / steer)。
/// 错误码:queue-item-not-found / steer-unavailable。
/// 返回变更应答 + splice 落档记录(调用方提交)
fn apply_queue_action(
    qs: &Mutex<QueueState>,
    wake: &Notify,
    item_id: &str,
    action: QueueAction,
) -> Result<(Value, Vec<SpliceRecord>), RpcError> {
    let not_found = || RpcError {
        code: "queue-item-not-found".into(),
        message: "queued item is no longer pending".into(),
        details: Value::Null,
    };
    let mut q = qs.lock_recover();
    match action {
        QueueAction::Edit(text) => {
            let Some(item) = q.pending.iter_mut().find(|i| i.id == item_id) else {
                return Err(not_found());
            };
            // QUEUE_EDIT_NON_TEXT:含图条目不接受编辑(文本替换会丢引用)
            if !item.images.is_empty() {
                return Err(RpcError {
                    code: "attachment-error".into(),
                    message: "queue edits accept text content only".into(),
                    details: json!({ "reason": "QUEUE_EDIT_NON_TEXT" }),
                });
            }
            item.text = text.clone();
            let pos = q.pending.iter().position(|i| i.id == item_id).unwrap_or(0);
            Ok((
                json!({ "accepted": true }),
                vec![SpliceRecord {
                    target: "next-turn",
                    start: pos,
                    removed: 1,
                    inserted: vec![SpliceItem {
                        id: item_id.to_string(),
                        text,
                        images: Vec::new(),
                        files: Vec::new(),
                        source: None,
                    }],
                }],
            ))
        }
        QueueAction::Remove => {
            let Some(pos) = q.pending.iter().position(|i| i.id == item_id) else {
                return Err(not_found());
            };
            q.pending.remove(pos);
            Ok((
                json!({ "accepted": true }),
                vec![SpliceRecord {
                    target: "next-turn",
                    start: pos,
                    removed: 1,
                    inserted: vec![],
                }],
            ))
        }
        QueueAction::Steer => {
            let Some(pos) = q.pending.iter().position(|i| i.id == item_id) else {
                return Err(not_found());
            };
            if !q.running {
                // steer 仅对 next-turn 且 agent running 可用
                return Err(RpcError {
                    code: "steer-unavailable".into(),
                    message: "current turn no longer accepts steering".into(),
                    details: Value::Null,
                });
            }
            // 不变式:pos 刚在同持锁区间内定位,pending 中间无人改动
            #[allow(clippy::expect_used)]
            let item = q.pending.remove(pos).expect("刚定位的条目必在");
            let at = {
                let mut steer = q.steer.lock_recover();
                let at = steer.len();
                steer.push_back(SteerInput {
                    id: item.id.clone(),
                    text: item.text.clone(),
                    images: item.images.clone(),
                    files: item.files.clone(),
                    source: None,
                });
                at
            };
            wake.notify_one();
            Ok((
                json!({ "accepted": true }),
                vec![
                    // 转移 = 两条 splice:next-turn 移除 + next-step 追加
                    SpliceRecord {
                        target: "next-turn",
                        start: pos,
                        removed: 1,
                        inserted: vec![],
                    },
                    SpliceRecord {
                        target: "next-step",
                        start: at,
                        removed: 0,
                        inserted: vec![SpliceItem {
                            id: item.id,
                            text: item.text,
                            images: item.images,
                            files: item.files,
                            source: None,
                        }],
                    },
                ],
            ))
        }
    }
}

/// 解析队列变更动作 payload(QueueAction 形状:
/// { kind: "edit", content: [text blocks] } | { kind: "remove" | "steer" }。
/// edit 仅接受 text 块,否则 queue-edit-non-text)
fn parse_queue_action(action: &Value) -> Result<QueueAction, RpcError> {
    match action["kind"].as_str() {
        Some("edit") => {
            let mut text = String::new();
            for block in action["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") => text.push_str(block["text"].as_str().unwrap_or_default()),
                    _ => {
                        return Err(RpcError {
                            code: "queue-edit-non-text".into(),
                            message: "queue edits accept text content only".into(),
                            details: json!({ "reason": "QUEUE_EDIT_NON_TEXT" }),
                        });
                    }
                }
            }
            Ok(QueueAction::Edit(text))
        }
        Some("remove") => Ok(QueueAction::Remove),
        Some("steer") => Ok(QueueAction::Steer),
        _ => Err(RpcError::bad_request(
            "action.kind 必须为 edit / remove / steer",
        )),
    }
}

/// 检索/血缘端口实现(SessionQueryTool 的宿主面)
struct SessionQueryPortImpl(Arc<AppHost>);

impl liuma_tools::session_query::SessionQueryPort for SessionQueryPortImpl {
    fn search(
        &self,
        query: &str,
        limit: usize,
        session: Option<&str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
        let host = Arc::clone(&self.0);
        let query = query.to_string();
        let session = session.map(String::from);
        Box::pin(async move {
            host.search_sessions(&query, limit, session.as_deref())
                .await
                .map_err(|e| e.message)
        })
    }

    fn trace_session(
        &self,
        session: &str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
        let host = Arc::clone(&self.0);
        let session = session.to_string();
        Box::pin(async move { host.session_trace(&session).map_err(|e| e.message) })
    }

    fn trace_event(
        &self,
        session: &str,
        seq: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
        let host = Arc::clone(&self.0);
        let session = session.to_string();
        Box::pin(async move { host.event_trace(&session, seq).map_err(|e| e.message) })
    }

    fn read_event(
        &self,
        session: &str,
        seq: u64,
        before: usize,
        after: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
        let host = Arc::clone(&self.0);
        let session = session.to_string();
        Box::pin(async move {
            host.event_read(&session, seq, before, after)
                .map_err(|e| e.message)
        })
    }
}

/// 问答端口实现(AskQuestionTool 的宿主面——阻塞 await 用户应答)
/// 子会话工厂实现(SubagentTool 的宿主面——创建带血缘的独立会话)
struct SessionFactoryImpl(Arc<AppHost>);

impl liuma_tools::subagent::SessionFactory for SessionFactoryImpl {
    fn create_subagent(&self, parent: &str) -> liuma_tools::subagent::SubagentSessionHandle {
        let id = self.0.create_subagent_session(parent);
        liuma_tools::subagent::SubagentSessionHandle {
            session_path: self.0.slot_path(&id),
            session_id: id,
        }
    }

    /// 重启恢复扫描:父会话下带 descriptor 标记的驻留子代理。
    /// 末事件非 settled = 中断(先冷修夏悬挂调用再重挂);已 settled =
    /// 静默重挂(ready 可续话态)。认领失败的(已有驻留)不返回。
    fn resumable_children(
        &self,
        parent: &str,
    ) -> Vec<(
        liuma_tools::subagent::SubagentSessionHandle,
        bool,
        String,
        String,
    )> {
        let mut out = Vec::new();
        for s in self.0.list_sessions() {
            if s.origin.as_deref() != Some("subagent")
                || s.parent_session_id.as_deref() != Some(parent)
            {
                continue;
            }
            let path = self.0.slot_path(&s.session_id);
            let events = liuma_host::persistence::jsonl::load_jsonl(&path).unwrap_or_default();
            let Some(desc) = events.iter().find(|e| e.r#type == "subagent/descriptor") else {
                continue;
            };
            let label = desc.data["label"].as_str().unwrap_or("").to_string();
            let prompt = desc.data["prompt"].as_str().unwrap_or("").to_string();
            let interrupted = events
                .last()
                .map(|e| e.r#type.as_str() != "subagent/settled")
                .unwrap_or(true);
            // terminated(terminate_agent 落的 settled)不复活:跳过
            let terminated = events
                .last()
                .map(|e| e.r#type == "subagent/settled" && e.data["stopReason"] == "terminated")
                .unwrap_or(false);
            if terminated {
                continue;
            }
            if interrupted {
                // 中断者先冷修复(与主会话同规则:悬挂 tool/call 补合成
                // result、开 turn 补收口)并持久化,重挂引擎才见一致历史。
                // open(追加)而非 create(截断):修复是补事件,不得清史。
                // 持 AppendLocks:冷修复与 attach 装配 / 离线收件箱追加
                // 同窗读写子日志,纳入同一锁纪律(计划 §1.7)
                let Ok(backend) = liuma_host::JsonlBackend::open(&path) else {
                    continue;
                };
                let log = Arc::new(Mutex::new(EventLog::new()));
                // 冷修复(单写者)同样走持久化汇:重放历史 + repair 合成
                // 收尾事件统一经汇落盘
                log.lock_recover()
                    .set_durability_sink(durability_sink(backend.clone()));
                let append_lock = self.0.append_locks.lock_for(&s.session_id);
                let _guard = append_lock.lock_recover();
                {
                    let mut l = log.lock_recover();
                    for ev in &events {
                        let _ = l.append(ev.clone());
                    }
                }
                repair_dangling_calls(&log);
            }
            if !self.0.claim_child(&s.session_id) {
                continue;
            }
            out.push((
                liuma_tools::subagent::SubagentSessionHandle {
                    session_id: s.session_id.clone(),
                    session_path: path,
                },
                interrupted,
                label,
                prompt,
            ));
        }
        out
    }

    fn release_child(&self, session_id: &str) {
        self.0.release_child(session_id);
    }
}

/// 子代理结算通知 port 真身:通知经投递阶梯送达(结算 = 固定文本的
/// send;父未附着时落离线收件箱,不再静默丢弃)。
struct SettlementNoticeImpl(Arc<AppHost>);

impl liuma_tools::subagent::SettlementNotificationPort for SettlementNoticeImpl {
    fn notify(
        &self,
        parent_session: &str,
        text: String,
        source: Value,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let host = Arc::clone(&self.0);
        let parent = parent_session.to_string();
        Box::pin(async move {
            host.notify_subagent_settled(&parent, text, source);
        })
    }
}

/// 对等寻址 port 真身:投递阶梯 + roster 门面(计划 §1.1/§1.2)。
/// 父面与子面 AgentMessageTool 的共同背端。
struct AddressingPortImpl(Arc<AppHost>);

impl liuma_tools::AddressingPort for AddressingPortImpl {
    fn deliver(
        &self,
        sender: &str,
        target: &str,
        text: &str,
        source: Value,
    ) -> Pin<Box<dyn Future<Output = Result<liuma_tools::DeliveryKind, String>> + Send + '_>> {
        let out = self.0.send_agent_message(sender, target, text, source);
        Box::pin(std::future::ready(out))
    }

    fn roster(&self, sender: &str) -> Vec<liuma_tools::RosterEntry> {
        self.0.agent_roster(sender)
    }
}

struct AskQuestionPortImpl(Arc<AppHost>);
impl liuma_tools::AskQuestionPort for AskQuestionPortImpl {
    fn ask(
        &self,
        session_id: &str,
        call_id: &str,
        questions: &[liuma_tools::QuestionItem],
        timeout_sec: i64,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> {
        let host = Arc::clone(&self.0);
        let session_id = session_id.to_string();
        let call_id = call_id.to_string();
        let questions = questions.to_vec();
        Box::pin(async move {
            host.ask_questions(&session_id, &call_id, &questions, timeout_sec)
                .await
        })
    }
}

/// 计划评审 port 真身:转发宿主面 review_plan(turn 内阻塞评审)
struct PlanReviewPortImpl(Arc<AppHost>);
impl liuma_plan::PlanReviewPort for PlanReviewPortImpl {
    fn review(
        &self,
        session_id: &str,
        plan: &str,
    ) -> Pin<Box<dyn Future<Output = Result<liuma_plan::PlanReviewDecision, String>> + Send>> {
        let host = Arc::clone(&self.0);
        let session_id = session_id.to_string();
        let plan = plan.to_string();
        Box::pin(async move { host.review_plan(&session_id, &plan).await })
    }
}

/// 沙箱升级审批闸门(宿主面实现;attach 时按会话注入 bash 工具)
struct ApprovalPortImpl {
    host: Arc<AppHost>,
    session_id: String,
}

impl liuma_tools::ApprovalPort for ApprovalPortImpl {
    fn request(
        &self,
        req: liuma_tools::EscalationRequest,
    ) -> Pin<Box<dyn Future<Output = liuma_tools::ApprovalOutcome> + Send>> {
        let host = Arc::clone(&self.host);
        let session_id = self.session_id.clone();
        Box::pin(async move { host.request_escalation(&session_id, req).await })
    }
}

/// 审批 pending 守卫:port future 被丢弃(turn 取消/中断)→ 清 pending +
/// 落 decided(cancelled) 收口——升级路径不复制 ask 通道的悬挂缺陷
struct ApprovalGuard {
    host: Arc<AppHost>,
    session_id: String,
    rpc_id: String,
    audit_id: String,
    log: Arc<Mutex<EventLog>>,
    /// 正常应答路径置 true(drop 不再收口)
    disarmed: bool,
}

impl Drop for ApprovalGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        self.host.pending.lock_recover().remove(&self.rpc_id);
        splice_event(&self.log, decided_envelope(&self.audit_id, "cancelled"));
        let _ = self.host.mux.send(frame(
            "question/resolved",
            serde_json::to_value(QuestionResolvedFrame {
                session_id: self.session_id.clone(),
                question_rpc_id: self.rpc_id.clone(),
                outcome: "cancelled".into(),
            })
            .unwrap_or(Value::Null),
        ));
    }
}

/// log-only 事件落档(turn 运行中;锁内定 seq + 落盘;泵侧 splice 同款)。
/// 返回落档 seq(调用方回声广播按 seq 定向,防并发 append 插队丢帧)
fn splice_event(log: &Arc<Mutex<EventLog>>, ev: EventEnvelope) -> Option<u64> {
    let committed = log.lock_recover().append(ev);
    if let Err(e) = &committed {
        error!("[liuma-core] 审批事件落档失败: {e}");
    }
    committed.ok()
}

fn decided_envelope(audit_id: &str, outcome: &str) -> EventEnvelope {
    EventEnvelope::new(
        "approval/decided",
        now_ms() as i64,
        json!({ "id": audit_id, "outcome": outcome }),
    )
}

/// hook/decision receipt 事件落档口(锁内 append 赋 seq;持久化由日志的
/// durability sink 独占——手动 backend.append 会双写,重载即被拒)
fn hook_event_sink(
    session_id: &str,
    log: &Arc<Mutex<EventLog>>,
    traj: &Arc<Mutex<crate::trajectory::TrajectoryFolder>>,
    mux: &broadcast::Sender<ServerRequest>,
) -> liuma_hooks::HookSink {
    let (sid, log, traj, mux) = (
        session_id.to_string(),
        Arc::clone(log),
        Arc::clone(traj),
        mux.clone(),
    );
    Arc::new(move |ty, data| {
        // 锁内 append 定 seq(持久化由日志 durability sink 独占);取出
        // 刚落的这一条(带 seq)再去推增量,不嵌套持锁。落档失败容忍
        // (receipt 非阻断面)——失败即无 seq,也就无从发布
        let Some(ev) = ({
            let mut l = log.lock_recover();
            l.append(EventEnvelope::new(ty, now_ms() as i64, data))
                .ok()
                .and_then(|seq| l.get(seq))
        }) else {
            return;
        };
        // 落档即推轨迹增量:本汇承载**带外**事件(钩子桥 hook/* 与决策
        // 场景 receipt),它们在引擎的事件回调之外产生,而直播的轨迹增量
        // 挂在那个回调上。只落档不推增量 = 轨迹永远看不见它们:折叠器的
        // 追平按 seq 缺口扫,而 `feed` 每喂一个事件就把水位推到该事件
        // seq,带外事件的 seq 会被随后的引擎事件跨过去,缺口再也补不回来。
        //
        // 会话流不在此列:决策事件已不经会话流展示,`hook/*` 本就不在
        // 翻译表内(未命中即丢弃)。
        feed_trajectory_delta(&sid, &traj, &ev, &mux);
    })
}

/// 决策场景钩子(哨兵 + 守卫;各自场景开关门控)。
/// 审批评审员不经此处(走 ApprovalPortImpl 旁路)。
///
/// receipt 走与钩子桥**同一个**宿主事件汇:落档之外还要推轨迹增量,
/// 否则带外 receipt 对轨迹永久不可见。
fn decision_hooks(
    decision: &Option<DecisionRuntime>,
    session_id: &str,
    log: &Arc<Mutex<EventLog>>,
    traj: &Arc<Mutex<crate::trajectory::TrajectoryFolder>>,
    mux: &broadcast::Sender<ServerRequest>,
) -> Vec<Arc<dyn liuma_agent_loop::hooks::HookPortObj>> {
    let Some(runtime) = decision.as_ref() else {
        return Vec::new();
    };
    let settings = runtime.settings.lock_recover().clone();
    liuma_app::decision_hook_ports(
        &runtime.port,
        &settings,
        log,
        hook_event_sink(session_id, log, traj, mux),
    )
}

/// 折叠价值裁定器(决策场景 `fold`;端口缺/场景关 = None = 引擎不咨询)。
///
/// receipt 走与钩子桥同一个宿主事件汇(落档之外推轨迹增量——带外
/// receipt 只落档不推增量,轨迹永远看不见它们)。
fn fold_judge_port(
    decision: &Option<DecisionRuntime>,
    session_id: &str,
    log: &Arc<Mutex<EventLog>>,
    traj: &Arc<Mutex<crate::trajectory::TrajectoryFolder>>,
    mux: &broadcast::Sender<ServerRequest>,
) -> Option<Arc<dyn liuma_agent_loop::value_judge::ValueJudge>> {
    let runtime = decision.as_ref()?;
    let settings = runtime.settings.lock_recover().clone();
    liuma_app::build_fold_judge(
        &runtime.port,
        &settings,
        log,
        hook_event_sink(session_id, log, traj, mux),
    )
}

/// 上下文裁判接线(turn 间隙的一次裁定)。
///
/// receipt 汇走与钩子桥、折叠裁定**同一个**宿主事件汇:落档之外还要推
/// 轨迹增量。抽成函数是为了让「用哪个汇」这条接线本身可被单测钉住
/// ——`liuma-app` 的 `judge_context` 只认注入的汇,装配面给错(如给只
/// 落档的 [`liuma_app::log_only_receipt_sink`])则轨迹里永远看不见裁判
/// 记录,而日志里一切正常(见
/// `context_judge_receipts_reach_the_live_trajectory`)。
async fn run_context_judge(
    log: &Arc<Mutex<EventLog>>,
    traj: &Arc<Mutex<crate::trajectory::TrajectoryFolder>>,
    mux: &broadcast::Sender<ServerRequest>,
    session_id: &str,
    port: &Arc<dyn liuma_decision::DecisionPort>,
    settings: &liuma_app::DecisionSettings,
    window: u64,
) -> anyhow::Result<Option<usize>> {
    let sink = hook_event_sink(session_id, log, traj, mux);
    liuma_app::judge_context(log, port, settings, window, &sink).await
}

/// 桥钩子 + 决策钩子合成单槽下发(HookChain 最严格者胜;全空 = 直通)
fn compose_hook_chain(
    bridge: Option<Arc<dyn liuma_agent_loop::hooks::HookPortObj>>,
    decision: Vec<Arc<dyn liuma_agent_loop::hooks::HookPortObj>>,
) -> Option<Arc<dyn liuma_agent_loop::hooks::HookPortObj>> {
    match (bridge, decision.is_empty()) {
        (Some(bridge), false) => {
            let mut ports = vec![bridge];
            ports.extend(decision);
            Some(Arc::new(liuma_agent_loop::hooks::HookChain::new(ports))
                as Arc<dyn liuma_agent_loop::hooks::HookPortObj>)
        }
        (Some(bridge), true) => Some(bridge),
        (None, false) => Some(Arc::new(liuma_agent_loop::hooks::HookChain::new(decision))
            as Arc<dyn liuma_agent_loop::hooks::HookPortObj>),
        (None, true) => None,
    }
}

fn outcome_name(outcome: liuma_tools::ApprovalOutcome) -> &'static str {
    match outcome {
        liuma_tools::ApprovalOutcome::AllowedOnce => "allowed-once",
        liuma_tools::ApprovalOutcome::Rejected => "rejected",
        liuma_tools::ApprovalOutcome::Cancelled => "cancelled",
        liuma_tools::ApprovalOutcome::Unavailable => "unavailable",
    }
}

/// 未决问询帧里每题的「多选」标志(question id → multiSelect)。
/// 帧载荷形状意外一律缺席,查不到按单选 —— 校验落在最严侧。
fn multi_select_flags(frame: &ServerRequest) -> HashMap<String, bool> {
    frame.payload["questions"]
        .as_array()
        .map(|questions| {
            questions
                .iter()
                .filter_map(|q| {
                    let id = q["id"].as_str()?;
                    Some((id.to_string(), q["multiSelect"].as_bool().unwrap_or(false)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 问题应答编码(questionResponsePayloadSchema 校验 + 工具结果形状)。
/// 校验:sessionId 匹配非空、answers 为数组、每项 id/selected 在场、**单选**
/// selected≤1、selected 与 custom 互斥;返回工具结果文本 JSON
/// `{"answers":[{id,selected[],custom?}]}`。
///
/// 「≤1」是单选题的形状约束,判据来自问询帧的 `multiSelect`(`flags`):多选
/// 题选 N 项本就是合法答案,曾一律按单选拒 → 整份载荷被退、pending 连带清空,
/// 模型只看到「未被应答」。
fn encode_answers(value: &Value, flags: &HashMap<String, bool>) -> Result<String, String> {
    let answers = value["answer"]["answers"]
        .as_array()
        .ok_or_else(|| "缺少 answer.answers 数组".to_string())?;
    let mut items = Vec::new();
    for a in answers {
        let id = a["id"]
            .as_str()
            .ok_or_else(|| "answer 需要 id".to_string())?;
        let selected = a["selected"]
            .as_array()
            .ok_or_else(|| "answer 需要 selected 数组".to_string())?;
        if selected.len() > 1 && !flags.get(id).copied().unwrap_or(false) {
            return Err(format!("单选题 {id} 的 selected 不能超过 1 项"));
        }
        let selected: Vec<&str> = selected.iter().filter_map(|s| s.as_str()).collect();
        let custom = a.get("custom").and_then(|c| c.as_str());
        if selected.iter().any(|s| s.is_empty()) && custom.is_some() {
            return Err("selected 与 custom 互斥".to_string());
        }
        let mut item = serde_json::Map::new();
        item.insert("id".into(), Value::String(id.to_string()));
        item.insert(
            "selected".into(),
            Value::Array(
                selected
                    .iter()
                    .map(|s| Value::String(s.to_string()))
                    .collect(),
            ),
        );
        if let Some(c) = custom.filter(|c| !c.is_empty()) {
            item.insert("custom".into(), Value::String(c.to_string()));
        }
        items.push(Value::Object(item));
    }
    Ok(json!({ "answers": items }).to_string())
}

/// 泵任务:消费 job 流(提交 / 队列变更 / 模式切换转发)。
/// 队列态变更 + 帧广播 + splice 落档(durable inbox);turn 事件的
/// 唯一写入者仍是驱动任务,泵只写 inbox splice(两条写入路径经
/// 日志互斥与 backend 写者锁串行,seq 序 = 真实顺序)
async fn pump_loop(
    host: Weak<AppHost>,
    slot: Arc<SessionSlot>,
    mut queue_rx: mpsc::UnboundedReceiver<Job>,
) {
    let Some(host) = host.upgrade() else { return };
    let Some(inner) = slot.inner.get() else {
        return;
    };
    let session_id = slot.id.clone();
    let qs = Arc::clone(&inner.qs);
    let wake = Arc::clone(&inner.wake);
    let driver_cmd = inner.driver_cmd.clone();
    let mux = host.mux.clone();
    while let Some(job) = queue_rx.recv().await {
        // 槽已摘除(detach):弃处理后续 Job,防旧泵以冻结高水位的
        // 旧 log 追加(重挂后与新日志双写)
        if inner.closed.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        match job {
            Job::Prompt {
                id,
                text,
                images,
                files,
                mode,
                contexts,
            } => {
                // 空闲即认领:入队帧与认领帧背靠背,中间帧只让桌面
                // 闪一帧队列条(「发消息都要过一遍排队 UI」);忙碌
                // 驻留时条目可见性靠帧,必须广播
                let was_running;
                let rec = {
                    let mut q = qs.lock_recover();
                    was_running = q.running;
                    match mode {
                        PromptMode::Queue => {
                            let at = q.pending.len();
                            q.pending.push_back(PendingItem {
                                id: id.clone(),
                                text: text.clone(),
                                images: images.clone(),
                                files: files.clone(),
                                contexts: contexts.clone(),
                            });
                            SpliceRecord {
                                target: "next-turn",
                                start: at,
                                removed: 0,
                                inserted: vec![SpliceItem {
                                    id,
                                    text,
                                    images,
                                    files,
                                    source: None,
                                }],
                            }
                        }
                        PromptMode::Steer => {
                            let mut steer = q.steer.lock_recover();
                            let at = steer.len();
                            steer.push_back(SteerInput {
                                id: id.clone(),
                                text: text.clone(),
                                images: images.clone(),
                                files: files.clone(),
                                source: None,
                            });
                            drop(steer);
                            SpliceRecord {
                                target: "next-step",
                                start: at,
                                removed: 0,
                                inserted: vec![SpliceItem {
                                    id,
                                    text,
                                    images,
                                    files,
                                    source: None,
                                }],
                            }
                        }
                    }
                };
                commit_splice(&inner.log, &rec);
                wake.notify_one();
                if was_running {
                    let _ = mux.send(queue_frame(&session_id, inner));
                }
            }
            Job::UpdateQueue {
                item_id,
                action,
                reply,
            } => {
                let result = apply_queue_action(&qs, &wake, &item_id, action);
                if let Ok((_, recs)) = &result {
                    for rec in recs {
                        commit_splice(&inner.log, rec);
                    }
                }
                let _ = mux.send(queue_frame(&session_id, inner));
                let _ = reply.send(result.map(|(v, _)| v));
            }
            Job::Notice { id, text, source } => {
                // 通知走 steer 通道(父空闲=驱动弹出作 turn 输入;忙碌=引擎
                // step 边界认领)。队列条不闪现通知:queue_frame 按 source 过滤。
                let rec = {
                    let q = qs.lock_recover();
                    let mut steer = q.steer.lock_recover();
                    let at = steer.len();
                    steer.push_back(SteerInput {
                        id: id.clone(),
                        text: text.clone(),
                        images: Vec::new(),
                        files: Vec::new(),
                        source: Some(source.clone()),
                    });
                    SpliceRecord {
                        target: "next-step",
                        start: at,
                        removed: 0,
                        inserted: vec![SpliceItem {
                            id,
                            text,
                            images: Vec::new(),
                            files: Vec::new(),
                            source: Some(source),
                        }],
                    }
                };
                commit_splice(&inner.log, &rec);
                wake.notify_one();
                let _ = mux.send(queue_frame(&session_id, inner));
            }
            Job::SetMode(mode) => {
                let _ = driver_cmd.send(DriverCmd::SetMode(mode));
            }
            Job::SetPermission(mode) => {
                let _ = driver_cmd.send(DriverCmd::SetPermission(mode));
            }
            Job::SetRoute {
                provider,
                model,
                reply,
            } => {
                let _ = driver_cmd.send(DriverCmd::SetRoute {
                    provider,
                    model,
                    reply,
                });
            }
            Job::SetApproval(policy) => {
                let _ = driver_cmd.send(DriverCmd::SetApproval(policy));
            }
            Job::SetTitle {
                title,
                source,
                reply,
            } => {
                let _ = driver_cmd.send(DriverCmd::SetTitle {
                    title,
                    source,
                    reply,
                });
            }
            Job::TitleLlmRequest {
                route,
                messages,
                reply,
            } => {
                let _ = driver_cmd.send(DriverCmd::TitleLlmRequest {
                    route,
                    messages,
                    reply,
                });
            }
            Job::Compact => {
                let _ = driver_cmd.send(DriverCmd::Compact);
            }
        }
    }
}

/// 驱动命令处理(与 turn 串行;session/mode 落档 + 广播尾事件)
async fn handle_driver_cmd(
    session: &mut AnySession,
    provider_info: &ProviderInfo,
    inner: &SlotInner,
    session_id: &str,
    mux: &broadcast::Sender<ServerRequest>,
    context_window: u64,
    cmd: DriverCmd,
) {
    match cmd {
        DriverCmd::SetMode(mode) => {
            if let Ok(seq) = session.session_event("session/mode", json!({ "mode": mode })) {
                broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq));
            }
        }
        DriverCmd::SetPermission(mode) => {
            if let Ok(seq) = session.session_event("sandbox/mode", json!({ "mode": mode })) {
                broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq));
            }
        }
        DriverCmd::SetRoute {
            provider,
            model,
            reply,
        } => {
            // 意图落档(route/selection)+ 引擎事实层注入(下回合
            // turn/start.route + [model changed] 通告对比目标)
            let outcome = session
                .session_event(
                    "route/selection",
                    json!({ "provider": provider, "model": model }),
                )
                .map(|seq| {
                    broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq));
                    session.set_turn_route(Some(json!({
                        "provider": provider, "model": model,
                    })));
                })
                .map_err(|e| RpcError::internal(format!("路由落档失败:{e:#}")));
            let _ = reply.send(outcome);
        }
        DriverCmd::SetApproval(policy) => {
            if let Ok(seq) = session.session_event("approval/policy", json!({ "policy": policy })) {
                broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq));
            }
        }
        DriverCmd::SetTitle {
            title,
            source,
            reply,
        } => {
            let outcome = session
                .session_event(
                    "title/set",
                    json!({ "title": title, "source": { "kind": source } }),
                )
                .map(|seq| {
                    broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq));
                    // title 投影帧(客户端 state.titles 增量;live 列表行
                    // 即时更新,与旧 apply 路径的客户端面一致)
                    let _ = mux.send(frame(
                        "session/projection",
                        serde_json::to_value(ProjectionFrame {
                            session_id: session_id.to_string(),
                            key: "title".into(),
                            value: json!(title),
                            seq: 0,
                        })
                        .unwrap_or(Value::Null),
                    ));
                })
                .map_err(|e| RpcError::internal(format!("标题落档失败:{e:#}")));
            let _ = reply.send(outcome);
        }
        DriverCmd::TitleLlmRequest {
            route,
            messages,
            reply,
        } => {
            let outcome = session
                .session_event(
                    "title/llm_request",
                    json!({ "route": route, "messages": messages, "maxTokens": 32 }),
                )
                .map(|seq| broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq)))
                .map_err(|e| RpcError::internal(format!("标题审计落档失败:{e:#}")));
            let _ = reply.send(outcome);
        }
        DriverCmd::SetHooks(port) => {
            // hooks 桥热替换(保存配置即生效;turn 边界换装,不中断运行中
            // turn)。None = 卸载全部钩子。
            session.set_hook_port_opt(port);
        }
        DriverCmd::SetValueJudge(port) => {
            // 折叠价值裁定器热替换(决策场景开关;turn 间隙生效——引擎在
            // 折叠开始时取端口,不中断运行中 turn)
            session.set_value_judge_opt(port);
        }
        DriverCmd::Compact => {
            // 手动压缩:摘要调用可达分钟级,await 阻塞的是驱动循环本身
            // (turn 间隙),新输入在队列排队、压完即处理(维护任务独占、
            // 插话排队语义)。压缩期间的 compaction/progress 与收口的
            // summary 经**与 turn 同款的渲染 sink** 实时下发(translate
            // 帧 + 轨迹增量)——此前传空闭包,进度一个字节都到不了桌面
            // (最久的维护任务反而最不可见);summary 随 sink 出帧,不再
            // 额外 broadcast_event(同帧重复)。
            // 失败/空落 compaction/error(kind 区分:empty=无历史可压,
            // 桌面渲染期换词典;error=真实失败,红色告警)
            let mut translator = Translator::new(provider_info.clone());
            // 统计聚合取 SlotInner 跨 turn 复用态(与 turn 认领同一份):
            // 按 `bd.next_seq()` 补洞——压缩落的 compaction/stats 是占用
            // 回落的唯一信号,漏推则占用卡停在压缩前(见 push_stats_frame
            // 的说明)
            let mut live = std::mem::take(&mut *inner.live.lock_recover());
            {
                // 预热:translator 依全量事件演进(零分配 prime,与
                // broadcast_event 同;一次日志扫描,相对分钟级摘要是零成本)
                let log = inner.log.lock_recover();
                log.for_each_from(live.bd.next_seq(), |ev| {
                    translator.prime(ev);
                    if stats::StatsAgg::is_stats_event(&ev.r#type) {
                        live.agg.apply(&ev.r#type, ev.time, &ev.data);
                    }
                    live.bd.push(ev);
                });
            }
            let provider_label = provider_info.provider.clone();
            let mut sink = |ev: &EventEnvelope| {
                if let Some(event) = translator.translate(ev)
                    && let Some(f) = event_frame(session_id, event)
                {
                    let _ = mux.send(f);
                }
                feed_trajectory_delta(session_id, &inner.traj, ev, mux);
                push_stats_frame(
                    session_id,
                    &inner.log,
                    mux,
                    &mut live,
                    &provider_label,
                    context_window,
                    ev,
                );
            };
            match session.compact_now(&mut sink).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    if let Ok(seq) = session.session_event(
                        "compaction/error",
                        json!({ "kind": "empty", "message": "No compactable history yet." }),
                    ) {
                        broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq));
                    }
                }
                Err(e) => {
                    if let Ok(seq) = session.session_event(
                        "compaction/error",
                        json!({ "kind": "error", "message": e.to_string() }),
                    ) {
                        broadcast_event(provider_info, &inner.log, session_id, mux, Some(seq));
                    }
                }
            }
            // 归还跨 turn 复用的统计态(下次认领取同一份续扫)
            *inner.live.lock_recover() = live;
        }
    }
    // 驱动命令落档的事件(压缩 summary 等)补喂轨迹折叠器(有变更即广播)
    sync_trajectory_from_log(session_id, &inner.log, &inner.traj, mux);
}

/// 驱动任务:拥有会话,串行驱动 turn。启动时检查待审计划(重启恢复);
/// turn 间隙处理驱动命令(SetMode)与待审计划发问(队列暂停 = 审批优先)。
/// 认领顺序:next-step(steer)先于 next-turn(队列)。
async fn driver_loop(
    host: Weak<AppHost>,
    slot: Arc<SessionSlot>,
    mut session: AnySession,
    mut driver_rx: mpsc::UnboundedReceiver<DriverCmd>,
    provider_info: ProviderInfo,
) {
    let session_id = slot.id.clone();
    let Some(host0) = host.upgrade() else { return };
    let Some(inner) = slot.inner.get() else {
        return;
    };
    let qs = Arc::clone(&inner.qs);
    let wake = Arc::clone(&inner.wake);

    // 重启/重连恢复:日志已有待审计划(崩溃时 turn 内评审未收口)→ re-ask。
    // live 路径的评审在 turn 内经 review_plan 阻塞完成,不再走到这里;
    // 应答终局经引导轮送达模型(原 turn 已随进程死亡,无工具结果可回填)
    if let Some(plan) = session.pending_plan() {
        let outcome = plan_question(&host0, &mut session, &session_id, plan).await;
        broadcast_event(&provider_info, &inner.log, &session_id, &host0.mux, None);
        match outcome {
            PlanReviewOutcome::Cancelled => {
                // 取消后注入引导轮:用户拿回轮次,模型停手等待
                inject_plan_guide_turn(&session_id, inner, &host0, PLAN_CANCEL_GUIDE);
            }
            PlanReviewOutcome::Declined { feedback } => {
                // 拒绝留在 plan 模式:反馈(或无反馈的修订指令)
                // 经引导轮直送模型修订重提
                let guide = match feedback.filter(|t| !t.trim().is_empty()) {
                    Some(fb) => plan_decline_guide(&fb),
                    None => PLAN_DECLINE_NO_FEEDBACK_GUIDE.to_string(),
                };
                inject_plan_guide_turn(&session_id, inner, &host0, &guide);
            }
            PlanReviewOutcome::Approved => {
                // 冷恢复同样补「开工」引导轮
                inject_plan_guide_turn(&session_id, inner, &host0, PLAN_APPROVED_GUIDE);
            }
        }
    }

    // 重启恢复:ask/requested 无终局(含 timed-out 未答)→ re-ask 为
    // Continued(新 rpc_id,callId 继承原 tool 行)。原 tool-call 已死
    // (悬空占位由 pair_dangling_tool_calls 补),应答注定走 steer——
    // 不等待、不落守卫,只把交互重新挂回 pending。折出后先放日志锁:
    // re_ask_continued 内部落档要再取同一把锁,持锁重入 = 自锁死
    let unresolved = {
        let l = inner.log.lock_recover();
        liuma_tools::ask_question::pending_asks(&l)
    };
    for entry in unresolved {
        // 同进程在途交互不重发:attach 懒触发,驱动首次 poll 可能晚于
        // live ask 落表(桌面重连/夹具直呼都会走到)——条目 id 仍在
        // pending 表即交互活着(等待中或已转 continued,baseline 会重放
        // 它),重发只会造出第二张幽灵卡抢走应答
        if host0.pending.lock_recover().contains_key(&entry.id) {
            continue;
        }
        re_ask_continued(&host0, inner, &session_id, entry);
    }

    // workspace 指令(AGENTS.md)逐步重扫(agent-instructions pre-step
    // compose):宿主持有 InstructionRuntimeState(版本缓存/排除集),每步读
    // 日志重建可见表 → stat 探测基线链+触碰后代目录 → 差分渲染增量载荷。
    // 触碰路径由引擎从 file_read/file_edit 参数收集并传入。
    {
        let log = Arc::clone(&inner.log);
        let ws_root = host0.resolve_session(&session_id).0;
        let home = liuma_host::default_liuma_root();
        let state = Mutex::new(liuma_host::InstructionRuntimeState::new());
        // 恢复式取锁:中毒也取回原值恢复(此前任一把锁中毒都静默跳过,
        // 指令基线不恢复)
        {
            let mut st = state.lock_recover();
            // 定向收集:compose 面只消费 user/message(visible_map),
            // 整表展开在 46 万事件会话 ≈ 379MB 瞬时分配
            let snapshot = {
                let l = log.lock_recover();
                l.collect_of_types(&["user/message"])
            };
            st.restore_from_log(&snapshot);
        }
        // turn 边界工作区快照(git 状态对比):Start 相记基线、End 相出
        // 变更载荷 → turn/end data.changes → 桌面交付变更层(bash 创建
        // 文件的盲区兜底)。非 git 工作区静默(见 workspace_snapshot)
        session.set_turn_tail_snapshot(Arc::new(crate::workspace_snapshot::GitTurnTail::new(
            ws_root.clone(),
        )));
        // 会话生效路由注入(事实层):路由事件命中 → 该选择(provider
        // 悬空由 session_provider 回落,事件本身照旧落档);否则解析面
        // 默认。随 turn/start 落档 + [model changed] 通告对比目标
        {
            let route = match host0.session_route(&session_id) {
                Some((pid, m)) => json!({ "provider": pid, "model": m }),
                None => json!({
                    "provider": host0.session_provider(&session_id).id,
                    "model": host0.session_model(&session_id),
                }),
            };
            session.set_turn_route(Some(route));
        }
        session.set_instructions_provider(Box::new(move |touches| {
            // 恢复式取锁:中毒也取回原值(此前任一把锁中毒都返回 None,
            // 该步的 workspace 指令整包缺席)
            let mut st = state.lock_recover();
            let events = log.lock_recover().collect_of_types(&["user/message"]);
            st.compose(&events, &home, &ws_root, touches)
        }));
    }

    // runtime-context 快照注入改由引擎内 RuntimeContextProjection 每步判断生成:
    // 宿主只注入渲染回调(读日志 fold 权限策略 +
    // workspace_root),投影在引擎侧跨步去重、折叠遮蔽时失效。冷附着重开会话恢复 retained。
    {
        let log = Arc::clone(&inner.log);
        let ws_root = host0.resolve_session(&session_id).0;
        session.set_context_provider(Box::new(move || {
            // 定向收集:权限快照只消费 sandbox/mode / approval/policy /
            // permission/preset 三类。恢复式取锁:中毒也取回原值(此前
            // .ok()? 让该步的权限快照整段缺席)
            let events = log.lock_recover().collect_of_types(&[
                "sandbox/mode",
                "approval/policy",
                "permission/preset",
            ]);
            let sections =
                crate::permission::snapshot_sections(&events, &ws_root.display().to_string());
            if sections.is_empty() {
                return None;
            }
            let current = crate::permission::join_snapshot_text(&sections);
            let ctx_sections = sections
                .into_iter()
                .map(|s| liuma_agent_loop::ContextSection {
                    name: s.name,
                    text: s.text,
                })
                .collect();
            Some((current, ctx_sections))
        }));
        session.restore_projection();
    }

    // skill 目录 + `/name` 手势注入(目录只在 skill 工具在场时发布;
    // 子代理不挂工具即同跳)。digest 幂等在宿主 SkillCatalogState,attach
    // 时从日志倒序恢复,重开不重发。血缘布尔同时供下方认领门共用。
    let is_subagent_session = read_session_header(slot.path.parent().unwrap_or(&slot.path))
        .1
        .as_deref()
        == Some("subagent");
    if !is_subagent_session {
        {
            let log = Arc::clone(&inner.log);
            let ws_root = host0.resolve_session(&session_id).0;
            let service = Arc::clone(&host0.skills);
            let state = Mutex::new(liuma_skill::SkillCatalogState::new());
            // 恢复式取锁:中毒也取回原值恢复(此前任一把锁中毒都静默
            // 跳过,重开会话的 skill 目录整包重发)
            {
                let mut st = state.lock_recover();
                // 定向收集(恢复面只消费 skill-catalog 注入的 user/message;
                // 此前整表深克隆 type+data ≈ 400MB 瞬时分配)
                let snapshot = {
                    let l = log.lock_recover();
                    l.collect_of_types(&["user/message"])
                        .into_iter()
                        .map(|e| (e.r#type, e.data))
                        .collect::<Vec<_>>()
                };
                liuma_skill::SkillCatalogState::restore_from_log(&mut st, snapshot);
            }
            session.set_skill_catalog_provider(Box::new(move || {
                // 恢复式取锁:中毒也取回原值(此前 let-else 返回 None)
                let mut st = state.lock_recover();
                st.compose(&service, &ws_root)
            }));
        }
        {
            let ws_root = host0.resolve_session(&session_id).0;
            let service = Arc::clone(&host0.skills);
            session.set_skill_gesture_provider(Box::new(move |texts| {
                liuma_skill::gesture_payloads(&service, &ws_root, texts)
            }));
        }
    }

    // hooks 桥(M4.2)+ 决策场景钩子([decision.stop].enabled):经
    // HookChain 合成单槽(最严格者胜);SessionStart detached 由宿主在
    // 装配后立即跑(上下文染色落档,不落 hook 对——turn 外)。
    // 无桥且无决策场景 = 不挂(引擎直通)。
    {
        let ws_root = host0.resolve_session(&session_id).0;
        let service = host0.build_hook_service();
        let bridge_port: Option<Arc<dyn liuma_agent_loop::hooks::HookPortObj>> =
            service.as_ref().map(|svc| {
                let sink: liuma_hooks::HookSink =
                    hook_event_sink(&session_id, &inner.log, &inner.traj, &host0.mux);
                Arc::new(liuma_hooks::service::HookPortImpl {
                    service: Arc::clone(svc),
                    session_id: session_id.clone(),
                    workspace: ws_root.clone(),
                    sink,
                    model: String::new(),
                    // 拍板 3:工具级审批面(无 = ask fail-closed;宿主面
                    // 在包 7 接线后经 request_tool_approval 注入)
                    approval: Some(host0.hook_tool_approval(&session_id)),
                    // 拍板 2:钩子与模型命令同一信任面(workspace-write)
                    sandbox: Some(liuma_sandbox::SandboxPolicy::workspace_write(
                        ws_root.clone(),
                    )),
                }) as Arc<dyn liuma_agent_loop::hooks::HookPortObj>
            });
        if let Some(hook) = compose_hook_chain(
            bridge_port,
            decision_hooks(
                &inner.decision,
                &session_id,
                &inner.log,
                &inner.traj,
                &host0.mux,
            ),
        ) {
            session.set_hook_port(hook);
        }
        // 折叠价值裁定(决策场景 fold;关 = None 卸载)
        session.set_value_judge_opt(fold_judge_port(
            &inner.decision,
            &session_id,
            &inner.log,
            &inner.traj,
            &host0.mux,
        ));
        // SessionStart detached(上下文可能错过首请求)
        if let Some(service) = &service {
            let ss_service = Arc::clone(service);
            let ss_session_id = session_id.clone();
            let ss_ws = ws_root.clone();
            let ss_log = Arc::clone(&inner.log);
            // SessionStart 链不 join(detached);任务句柄显式 drop
            drop(tokio::spawn(async move {
                let source = "startup";
                let merged = ss_service
                    .run_session_start(&ss_session_id, &ss_ws, source, None)
                    .await;
                if let Some(text) = merged.additional_context.first() {
                    // 上下文染色落档(kind=plugin mislabel guard 的 RS 面);
                    // 持久化归日志的 durability sink(单写权威)——手动
                    // backend.append 会把同一 seq 落两行,会话重载即被
                    // 连续性守卫拒收
                    let payload = serde_json::json!({
                        "id": Uuid::now_v7().to_string(),
                        "content": text,
                        "source": { "kind": "plugin", "plugin": "hooks", "form": "session-start" },
                    });
                    // 恢复式取锁:中毒也取回原值落档(此前 if let Ok 在中毒
                    // 时静默丢弃 session-start 注入)
                    {
                        let mut l = ss_log.lock_recover();
                        let ev = EventEnvelope::new(
                            "user/message",
                            {
                                SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .map(|d| d.as_millis() as i64)
                                    .unwrap_or(0)
                            },
                            payload,
                        );
                        let _ = l.append(ev);
                    }
                }
            }));
        }
    }

    loop {
        // 命令间隙处理(与 turn 串行;turn 内到达的命令延后到下一轮)
        while let Ok(cmd) = driver_rx.try_recv() {
            handle_driver_cmd(
                &mut session,
                &provider_info,
                inner,
                &session_id,
                &host0.mux,
                host0.session_context_window(&session_id),
                cmd,
            )
            .await;
        }
        // 认领门:subagent-origin 会话的 turn 驱动权专属驻留循环
        // (SubagentTool spawn 的 LoopEngine)——槽位 driver 只服务主会话;
        // 无驻留的 subagent 会话 = 只读视图,其消息经阶梯投给有驻留的
        // 活体或落收件箱(计划 §1.4,回归锁:双驱动收口)
        let claimed = if is_subagent_session {
            None
        } else {
            // 认领:steer 优先(锁序:qs → steer 各自获取,不交叉持有)
            {
                let steer = qs.lock_recover().steer.clone();
                let mut steer_guard = steer.lock_recover();
                if let Some(s) = steer_guard.pop_front() {
                    Some((
                        s.id,
                        s.text,
                        s.images,
                        s.files,
                        "next-step",
                        Vec::new(),
                        s.source,
                    ))
                } else {
                    drop(steer_guard);
                    let mut q = qs.lock_recover();
                    q.pending.pop_front().map(|p| {
                        (
                            p.id,
                            p.text,
                            p.images,
                            p.files,
                            "next-turn",
                            p.contexts,
                            None,
                        )
                    })
                }
            }
        };
        let Some((id, text, images, files, target, contexts, input_source)) = claimed else {
            // 无活干:等待唤醒(提交必 notify;唤醒后重查,覆盖 notify 合流)
            tokio::select! {
                _ = wake.notified() => {}
                cmd = driver_rx.recv() => {
                    let Some(cmd) = cmd else { return }; // 泵已死(槽被移除)
                    // 槽已摘除:命令弃处理(同泵 closed 守卫,防旧 log 双写)
                    if inner.closed.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    handle_driver_cmd(
                        &mut session,
                        &provider_info,
                        inner,
                        &session_id,
                        &host0.mux,
                        host0.session_context_window(&session_id),
                        cmd,
                    )
                    .await;
                }
            }
            continue;
        };
        // running 标记 + 状态广播(认领 splice 前——steer-unavailable 判断窗口)
        slot.running
            .store(true, std::sync::atomic::Ordering::Relaxed);
        qs.lock_recover().running = true;
        let _ = host0.host.send(frame(
            "host/session-status",
            serde_json::to_value(HostSessionStatus {
                session_id: session_id.clone(),
                running: true,
            })
            .unwrap_or(Value::Null),
        ));
        // 认领 splice(出队记录;与 turn 事件同 seq 序,先于 user/message)
        if let Ok(seq) = session.session_event(
            "agent/inbox/spliced",
            json!({ "target": target, "start": 0, "removedCount": 1, "inserted": [] }),
        ) {
            broadcast_event(
                &provider_info,
                &inner.log,
                &session_id,
                &host0.mux,
                Some(seq),
            );
        }
        // 队列帧(认领后待运行条目已出队)
        let _ = host0.mux.send(queue_frame(&session_id, inner));
        // 翻译器计数预热(驻留 `live.translator`,跨认领连续——每认领
        // 新建会让第二轮起 turn 计数归 1,帧流键撞首轮节点;扫描既有
        // 日志做零分配 prime——全量 translate 每事件构造 JSON 后丢弃,
        // 长会话是纯浪费)
        // 统计聚合跨 turn 复用(SlotInner 持有):按 `bd.next_seq()` 补洞,
        // 首次认领从 seq 1 起等价全量重建,后续认领只追增量。预热窗与
        // `bd` 水位同源,翻译器与聚合的状态推进保持一致。
        // 窗口随会话模型解析(与引擎压缩阈值同源)
        let context_window = host0.session_context_window(&session_id);
        let mut live = std::mem::take(&mut *inner.live.lock_recover());
        if live.translator.is_none() {
            live.translator = Some(Translator::new(provider_info.clone()));
        }
        let mut translator = live
            .translator
            .take()
            .unwrap_or_else(|| Translator::new(provider_info.clone()));
        // 恢复式取锁:中毒也取回原值追平(此前 if let Ok 在中毒时跳过,
        // 翻译器与统计态停在缺口前)
        {
            let l = inner.log.lock_recover();
            l.for_each_from(live.bd.next_seq(), |ev| {
                translator.prime(ev);
                if stats::StatsAgg::is_stats_event(&ev.r#type) {
                    live.agg.apply(&ev.r#type, ev.time, &ev.data);
                }
                live.bd.push(ev);
            });
        }
        // routes 的提供方半边 = 会话生效路由的 provider(与 session_stats
        // / 直播推送同源)
        let provider_label = host0.resolve_route(&session_id).provider.id;
        let mux = host0.mux.clone();
        let sid = session_id.clone();
        // 4a 完整溯源模型:本 turn 的注入上下文队列(contexts,transient,不
        // 入 durable 队列)+ runtime-context 快照(变更才产出)。二者合并为
        // 单一注入载荷数组,作为 turn_with 的 contexts 入参交给引擎——由
        // 引擎在真实用户消息**之后**依序落档为 user/message + source.kind
        // (preStep `[...claimed, context]` 事件序)。
        let mut injection: Vec<Value> = Vec::new();
        for ctx in &contexts {
            // 消息 id 宿主预分配(v7;载荷可已带 id,缺省补上,与 user/message 同规)
            let mut ctx = ctx.clone();
            if ctx.get("id").and_then(|v| v.as_str()).is_none() {
                ctx["id"] = json!(Uuid::now_v7().to_string());
            }
            injection.push(ctx);
        }
        // 新会话 pin 默认权限预设(pinInitialPermission):日志尚无
        // sandbox/mode + approval/policy + permission/preset 事件时,按默认
        // 权限预设补全三事实,使 default_permission_preset 生效且 fold/回放
        // 确定性。子代理/已 pin 会话沿用继承事件,不再补。此属于权限事件
        // (非注入),不作为 contexts 交给引擎。
        {
            // 借用式扫描(iter() 是 owned 全展开,逐事件克隆)
            let mut has = false;
            // 恢复式取锁:中毒也取回原值扫描(此前 if let Ok 在中毒时把
            // 「无权限事件」当成真,重复写入默认 preset)
            {
                let l = inner.log.lock_recover();
                l.for_each(|e| {
                    if !has && (e.r#type == "sandbox/mode" || e.r#type == "permission/preset") {
                        has = true;
                    }
                });
            }
            let has_permission_events = has;
            if !has_permission_events {
                let preset = host0.default_permission();
                if let Some(spec) = crate::permission::PRESETS.iter().find(|p| p.name == preset) {
                    let preset_name = spec.name.to_string();
                    for (ty, val) in [
                        ("permission/preset", json!({ "preset": preset_name })),
                        ("sandbox/mode", json!({ "mode": spec.sandbox })),
                        ("approval/policy", json!({ "policy": spec.approval })),
                    ] {
                        let _ = session.session_event(ty, val);
                    }
                    broadcast_event(&provider_info, &inner.log, &session_id, &host0.mux, None);
                }
            }
        }
        // 来源染色:通知等带 source 的认领条目交引擎,随真实用户
        // 消息落档;普通条目显式清 None(每次认领必设,无跨 turn 残留)。
        // 离线收件箱转存条目的 inboxId 预先取出(turn 收尾落 consumed 用)
        let inbox_id = input_source
            .as_ref()
            .and_then(|s| s["inboxId"].as_str())
            .map(str::to_string);
        session.set_input_source(input_source);
        // runtime-context 快照注入已移入引擎内 RuntimeContextProjection(每步判断生成,
        // 见 driver_loop 开头 set_context_provider)。此处 injection 仅承载用户主动注入
        // (如 @session 引用),不再预组装 runtime 快照。
        let outcome = session
            .turn_with(
                &text,
                Some(&id),
                &images,
                &files,
                &injection,
                &mut |ev: &EventEnvelope| {
                    if let Some(event) = translator.translate(ev)
                        && let Some(f) = event_frame(&sid, event)
                    {
                        let _ = mux.send(f);
                    }
                    // 引擎 step 边界领用插队会落 enqueue/dequeue 对:队列
                    // 镜像(steer_buf)随排空即变,此处补发队列帧 retire
                    // 桌面端待投递气泡——引擎路径无其他帧广播点,缺帧则
                    // 幽灵「待投递」气泡滞留(#29 双影)
                    if ev.r#type == "agent/inbox/spliced" {
                        let _ = mux.send(queue_frame(&sid, inner));
                    }
                    // 轨迹增量:落档即折叠出账,变更即推 delta(亚回合粒度;
                    // 工具/消息/请求在轨迹面板落档即现)
                    feed_trajectory_delta(&sid, &inner.traj, ev, &mux);
                    push_stats_frame(
                        &sid,
                        &inner.log,
                        &mux,
                        &mut live,
                        &provider_label,
                        context_window,
                        ev,
                    );
                },
            )
            .await;
        // 离线收件箱条目收尾:turn 输入(user/message)已落档,紧跟
        // consumed——顺序不可反(attach 转存注释):先落 consumed 再
        // 输入的崩溃窗口会丢消息,现顺序 = 重投一次(at-least-once)。
        // ignorable 直写(未登记类型;session_event 落普通信封会被
        // 读取方守卫拒整份日志)
        if let Some(inbox_id) = inbox_id {
            let ev = EventEnvelope::new_ignorable(
                "agent/inbox/consumed",
                now_ms() as i64,
                json!({ "id": inbox_id }),
            );
            // 恢复式取锁:中毒也取回原值落档(此前 if let Ok 在中毒时把
            // 「已消费」标记静默丢弃——该收件箱条目重启后重投)
            {
                let mut l = inner.log.lock_recover();
                let _ = l.append(ev);
            }
        }
        // 归还跨 turn 复用的统计态(下次认领/压缩取同一份续扫);
        // 翻译器随(turn sink 的可变借用已随 turn_with 结束)
        live.translator = Some(translator);
        *inner.live.lock_recover() = live;
        slot.running
            .store(false, std::sync::atomic::Ordering::Relaxed);
        qs.lock_recover().running = false;
        let _ = host0.host.send(frame(
            "host/session-status",
            serde_json::to_value(HostSessionStatus {
                session_id: session_id.clone(),
                running: false,
            })
            .unwrap_or(Value::Null),
        ));
        // turn/error 已由引擎落档并经 sink 直播;此处进程日志留痕
        // (此前 `let _` 丢弃——turn 失败完全静默)
        if let Err(e) = &outcome {
            error!("[liuma-core] turn 失败 {session_id}: {e}");
        }

        // 4b:LLM 语义标题生成。
        // 仅对顶层会话(无 parent)且尚无标题时,在首 turn 的 user/message
        // 落档后触发一次;离线异步,不阻塞 turn(fire-and-forget +
        // 60s 超时)。重复 turn 不再生成(in-flight + titles 已存双保险),
        // 手动 rename 后 session_title() 已 Some → 跳过。
        {
            // slot.path 是 session.jsonl 文件;血缘 header 在会话**目录**下,
            // 故从路径的父目录读(与 list_sessions/log 的 read_session_header(&path) 一致)
            let session_dir = slot.path.parent().map(|p| p.to_path_buf());
            let (parent, _) = session_dir
                .as_deref()
                .map(read_session_header)
                .unwrap_or((None, None));
            let already_titled = host0.session_title(&session_id).is_some();
            if parent.is_none() && !already_titled {
                // 恢复式取锁:中毒也取回原值(此前 .ok() 把中毒当成「无首条
                // 消息」,标题生成被跳过)
                let first_text = {
                    let l = inner.log.lock_recover();
                    l.iter()
                        .find(|e| e.r#type == "user/message")
                        .and_then(|e| e.data["content"].as_str().map(str::to_owned))
                };
                // 只对「首条 user 消息内容」触发生成(automatic 模式:首条
                // prompt 触发;且消息文本非空)
                if let Some(first_text) = first_text.filter(|t| !t.trim().is_empty()) {
                    let host_task = host0.clone();
                    let sid = session_id.clone();
                    // 生成在后台跑,不阻塞 turn;此处 spawn 到
                    // registry 所在 tokio 任务池(attach 时已 spawn 的任务即在此全局池)
                    tokio::spawn(async move {
                        let _ = host_task.generate_llm_title(&sid, &first_text).await;
                    });
                }
            }
        }

        // turn 后不再发计划审批问询:live 评审在 turn 内经 exit_plan_mode
        // → review_plan 阻塞完成(批准/拒绝/取消的结果即工具结果,模型
        // 同 turn 继续);此处若仍见待审计划,属崩溃残留,由驱动启动时的
        // re-ask 路径覆盖。

        // 决策上下文裁判(turn 间隙维护;[decision.context].enabled 才有):
        // 压力达标才出网;裁决先落档,效果在派生层(「模型可见 ⟺ 已记录」
        // 不变式不受影响)。失败静默(fail-open,压力不足即 None)。
        if let Some(runtime) = &inner.decision {
            let settings = runtime.settings.lock_recover().clone();
            if settings.context.enabled {
                let window = host0.session_context_window(&session_id);
                match run_context_judge(
                    &inner.log,
                    &inner.traj,
                    &host0.mux,
                    &session_id,
                    &runtime.port,
                    &settings,
                    window,
                )
                .await
                {
                    Ok(Some(n)) if n > 0 => {
                        debug!(
                            "[liuma-core] decision context prune {session_id}: {n} outputs pruned"
                        );
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

//! turn 引擎:驱动一次 turn 的完整事件序列。
//!
//! 事件序列(无工具路径):
//! turn/start → user/message → step/start → (chunk* → assistant/message) → step/end → turn/end
//!
//! 记录优先:每个事件先 append 进 [`EventLog`] 并触发 `sink`(持久化),
//! 再进入后续处理——「模型可见 ⟺ 已记录」在 loop 侧的体现是
//! 出网请求的消息**只能**来自日志派生(derive_messages)。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tracing::{error, warn};

use crate::cancel::CancelToken;
use crate::runtime_context::{ContextSection, RuntimeContextProjection};
use liuma_session::audit::{BOUNDARY_LLM, BOUNDARY_TOOL, audit_call_event};
use liuma_session::events::derive_visible_messages;
use liuma_session::{EventEnvelope, EventLog};
use serde_json::Value;
use thiserror::Error;

use crate::RequestHeader;
use crate::retry::RetryPolicy;
use crate::transport::{LlmEvent, LlmTransport, TransportError};

/// 压缩进度落档的最小时间间隔(毫秒;与字符增量阈值取或——逐 token
/// 落档会灌爆日志与 durability sink)
const PROGRESS_MIN_INTERVAL_MS: i64 = 200;

/// 循环相位(对等 WIT `liuma:loop/driver` phase;最小集)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 空闲
    Idle,
    /// turn 进行中
    Running,
    /// 已停止(取消或完成后的终态,直到下一次 send 复位)
    Stopped,
}

/// turn 结果
#[derive(Debug, Clone, PartialEq)]
pub struct TurnOutcome {
    /// 助手最终消息内容
    pub assistant_message: String,
    /// 本 turn 消费的事件 seq 区间(含端点)
    pub seq_range: (u64, u64),
}

/// loop 错误
#[derive(Debug, Error, PartialEq)]
pub enum LoopError {
    /// 传输失败(分类见 [`TransportError`];重试耗尽/不可重试才到此处)
    #[error("transport: {0}")]
    Transport(TransportError),
    /// 日志层错误(seq 连续等)
    #[error("log: {0}")]
    Log(String),
    /// phase 违例(turn 进行中又 send)
    #[error("invalid phase transition: running 中不可再 send")]
    Busy,
    /// 取消令牌在安全点触发(软取消;turn/end 已记录 cancelled 归因)
    #[error("cancelled")]
    Cancelled,
}

/// 折叠触发来源(审计载荷与台账的归因面)。
///
/// 与压力门槛是两个问题:来源说「谁要求压的」,门槛说「够不够压」。
/// 自动折叠靠门槛判定;手动与溢出都是越门强制(故同走 `Some(0)`)——
/// 只凭门槛值反推来源会把溢出记成自动,故来源显式传入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldTrigger {
    /// 自动:上下文量测越过压力阈值
    Auto,
    /// 手动(`/compact`):显式要求,无门槛
    Manual,
    /// 溢出:provider 报上下文超长,强制压一次再重试
    Overflow,
}

impl FoldTrigger {
    /// 载荷与台账用的词
    pub fn as_str(self) -> &'static str {
        match self {
            FoldTrigger::Auto => "auto",
            FoldTrigger::Manual => "manual",
            FoldTrigger::Overflow => "overflow",
        }
    }
}

/// 一次折叠的结果(`Skipped` = 低于阈值/无可压缩/前缀退化)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldOutcome {
    /// 未折叠
    Skipped,
    /// 已折叠落档
    Folded {
        /// compaction/summary 事件 seq(广播锚)
        seq: u64,
        /// 折叠条数
        items: u64,
        /// 折叠前缀估算 token
        tokens: u64,
    },
}

/// 流式消费累积态(回调侧零借用:事件经 channel,消费侧在主帧处理)
#[derive(Default)]
struct StreamAcc {
    assistant_text: String,
    final_message: Option<Value>,
    usage: Option<Value>,
    /// 流内失败帧(provider 以数据帧报错;引擎终态判定用)
    failure: Option<Value>,
}

impl StreamAcc {
    /// 本次尝试是否已向日志落过内容帧(chunk/物化消息)——重试前
    /// 据此决定是否需要 `assistant/stream-reset` 丢弃标记
    fn has_streamed_content(&self) -> bool {
        !self.assistant_text.is_empty() || self.final_message.is_some()
    }
}

/// 一条运行中 turn 的中途输入(steer;宿主在提交时分配持久 id,
/// 与队列行 / 认领 splice 共用同一 id —— UI 据此把消息渲染为 steering)
#[derive(Debug, Clone)]
pub struct SteerInput {
    /// 消息 id(持久;与 session/queue 帧行、agent/inbox/spliced 一致)
    pub id: String,
    /// 文本内容
    pub text: String,
    /// 图片附件(准入在宿主 prompt 侧完成,此处只携带持久引用)
    pub images: Vec<liuma_attachment::ImageAttachmentRef>,
    /// 文件附件(持久引用;与图片同形穿线,准入在宿主 prompt 侧)
    pub files: Vec<liuma_attachment::FileAttachmentRef>,
    /// 来源染色(None = 真实用户 steer)。subagent 结算通知等宿主
    /// 内部注入携带 `source.kind`(如 "subagent-settled"),随 user/message
    /// 落档,客户端凭此分流渲染(以此字段为唯一分类权威)。
    pub source: Option<Value>,
}

/// turn 引擎。状态 = 日志 + phase + inbox;跨 turn 保留日志,phase 回 Idle。
pub struct LoopEngine {
    log: Arc<Mutex<EventLog>>,
    phase: Phase,
    inbox: Vec<String>,
    header: RequestHeader,
    /// 上次审计落档完整快照的 header(深比对;None = 尚未落过)。
    /// 信封不变时不重复携带 systemPrompt/tools,防日志膨胀
    /// (headerEquals 去重)
    logged_header: Option<RequestHeader>,
    /// 软取消令牌(安全点检查:step 边界、工具执行前;默认永不取消)
    cancel: CancelToken,
    /// 运行中 turn 的中途输入缓冲(steer;None = 未装配 steer 支持)
    steer_buf: Option<Arc<Mutex<VecDeque<SteerInput>>>>,
    /// 下一 turn 真实用户消息的来源染色(None = 真实用户)。宿主认领
    /// 带 source 的条目(如 subagent 结算通知)时设置,run_turn 消费——
    /// 宿主每次认领必设(有则 Some、无则 None),不存在跨 turn 残留。
    pending_input_source: Option<Value>,
    /// 自动折叠压力阈值 token(可调小测试;默认 [`liuma_compaction::threshold_tokens`])
    fold_threshold_tokens: u64,
    /// 自动折叠保留尾 token(可调小测试;默认 [`liuma_compaction::retain_tokens`])
    fold_retain_tokens: u64,
    /// 会话级 runtime-context 投影(retained 快照去重;每步 project,折叠命中失效)。
    /// 引擎跨 turn 保留,替代 driver 的 `last_runtime_snapshot` 单文本比对。
    projection: RuntimeContextProjection,
    /// 每步渲染 runtime-context 快照的回调(宿主注入;返回渲染后的
    /// `(current 文本, sections)`;None = 无快照)。渲染权策略在宿主侧
    /// (liuma-core permission),引擎只管投影去重 + 落档。
    context_provider: Option<ContextProvider>,
    /// workspace 指令(AGENTS.md)每步重扫回调(宿主注入;入参 = 上一步
    /// 工具触碰的路径,返回完整注入 user/message 载荷或 None)。差分/版本
    /// 缓存全在宿主 InstructionRuntimeState,引擎只管按序落档。
    instructions_provider: Option<InstructionsProvider>,
    /// skill 目录每步回调(宿主注入;digest 幂等在宿主,变化才 Some)。
    /// 排在 runtime 快照之后、手势之前。
    skill_catalog_provider: Option<SkillCatalogProvider>,
    /// `/name` 手势注入回调(宿主注入;入参 = 本步用户面消息文本,
    /// 返回注入载荷列表,排在全部注入最后)。
    skill_gesture_provider: Option<SkillGestureProvider>,
    /// hooks 拦截点(宿主注入;None = 无钩子,零开销直通)。四调用点:
    /// prompt-submit / pre-tool / post-tool / stop(M4.2 拍板 1)。
    hook_port: Option<Arc<dyn crate::hooks::HookPortObj>>,
    /// turn 边界工作区快照端口(宿主注入;Start 记基线/End 取变更
    /// 载荷,见 turn_tail)。None = 无快照,turn/end data 恒空
    turn_tail_snapshot: Option<Arc<dyn crate::turn_tail::TurnTailSnapshotObj>>,
    /// 本会话生效路由 `{provider, model}`(宿主在 attach/切换时注入;
    /// 事实层最小面)。Some = 随每次 turn/start
    /// 落档,并作为 [model changed] 通告的对比目标;None = 不落路由
    turn_route: Option<Value>,
    /// 折叠价值裁定端口(宿主注入;None = 不咨询,零开销直通)。
    /// 时机 = 选段之后、摘要之前(此时才有有界候选集;摘要后
    /// checkpoint 已定型)。见 [`crate::value_judge`]。
    value_judge: Option<Arc<dyn crate::value_judge::ValueJudge>>,
    /// 每 step 重建 header 的回调(宿主注入;None = 沿用 turn 开始时的
    /// header)。per-request 组装:turn 中途落档的状态事件(如计划
    /// 批准切回 standard)立即反映到下一步的提示词段——批准结果
    /// 「carry out from your next step」与 plan 段不再打架。工具声明
    /// 不来自日志,重建后由引擎重注。
    header_rebuilder: Option<StepHeaderRebuilder>,
    /// 本 turn 内待下探的触碰路径(file_read/file_edit 的 path 参数);
    /// 下一次组合指令时消费并清空,turn 结束自然丢弃
    pending_touches: Vec<String>,
    /// 请求失败重试策略(测试注入短延迟)
    retry_policy: RetryPolicy,
    /// 抖动随机源(∈ [0,1];默认取 uuid v7 随机位,测试注入固定样本)
    random_source: Box<dyn Fn() -> f64 + Send + Sync>,
    /// 已落档 `turn/start` 计数:构造时基线扫描一次,此后随本引擎提交
    /// 递增(hook_turn_no 的 O(1) 来源——原每轮全日志 filter().count()
    /// 是 O(n) 扫)。正确性前提:`turn/start` 写者唯一(本引擎;
    /// 一会话一引擎一日志,生产与测试夹具均如此)
    turn_starts: u64,
}

/// 每 step 重建 header 的回调类型(宿主注入;输入共享日志,产出新 header)。
/// 与其余回调端口同取 `Send + Sync`:引擎因此可跨线程共享
/// (`run_turn` 的 future 可 spawn——分段的辅助方法持 `&self` 跨 await)
pub type StepHeaderRebuilder = Box<dyn Fn(&EventLog) -> RequestHeader + Send + Sync>;

/// 每步重扫 workspace 指令的回调类型(宿主注入;`&[String]` = 上步触碰路径)
pub type InstructionsProviderFn = dyn Fn(&[String]) -> Option<Value> + Send + Sync;
/// 每步重扫 workspace 指令的回调(宿主注入;`&[String]` = 上步触碰路径)。
pub type InstructionsProvider = Box<InstructionsProviderFn>;

/// 每步渲染 runtime-context 快照的回调(宿主注入;`None` = 无快照)。
pub type ContextProvider = Box<dyn Fn() -> Option<(String, Vec<ContextSection>)> + Send + Sync>;

/// 每步渲染 skill 目录的回调(宿主注入;`Some` = 完整 user/message 载荷
/// {content, source}。目录变化才 Some——digest 幂等在宿主 SkillCatalogState,
/// 引擎只管按序落档;None = 无变化不重发)。
pub type SkillCatalogProvider = Box<dyn Fn() -> Option<Value> + Send + Sync>;

/// 本步用户面消息文本 → `/name` 手势注入载荷(引擎在全部注入之后
/// 追加落档——序:「背景在前,模型要执行的材料在后,最贴近它的
/// 回答」)。仅扫真实用户消息(外部文本不可伪造手势)。
pub type SkillGestureProvider = Box<dyn Fn(&[String]) -> Vec<Value> + Send + Sync>;

/// 默认抖动随机源:uuid v7 的随机位(62 bit)折算 [0,1)。
/// 同一毫秒内连续调用各自独立,足以做退避抖动(非密码学场景)
fn uuid_random() -> f64 {
    (uuid::Uuid::now_v7().as_u128() >> 64) as f64 / (1u128 << 64) as f64
}

/// 路由标签:同 provider 只显 model,跨 provider 显 provider/model
/// (通告文案两侧各取指向对方视角的标签)
fn route_label(route: &Value, other: &Value) -> String {
    let model = route
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if route.get("provider") == other.get("provider") {
        model.to_string()
    } else {
        let provider = route
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        format!("{provider}/{model}")
    }
}

/// 一个 turn 的输入(宿主提交面;整个 turn 不变)。收敛
/// [`LoopEngine::run_turn`] 的位置实参:图片 / 文件附件与用户主动注入的
/// 上下文,大多数调用点为空
#[derive(Clone, Copy, Default)]
pub struct TurnInputs<'a> {
    /// 用户输入文本
    pub input: &'a str,
    /// 宿主预分配的消息 id(队列条目携带;重放稳定)。None = 引擎生成 v7
    pub input_id: Option<&'a str>,
    /// 图片附件(准入在宿主 prompt 侧完成,此处只携带持久引用)
    pub images: &'a [liuma_attachment::ImageAttachmentRef],
    /// 文件附件(与图片同形穿线,准入在宿主 prompt 侧)
    pub files: &'a [liuma_attachment::FileAttachmentRef],
    /// 用户主动注入的上下文条目(每步落档为 user/message;与宿主渲染的
    /// runtime 快照、workspace 指令相互独立)
    pub contexts: &'a [Value],
}

impl<'a> TurnInputs<'a> {
    /// 纯文本输入(无附件、无上下文;id 由引擎生成)
    pub fn new(input: &'a str) -> Self {
        Self {
            input,
            ..Self::default()
        }
    }
}

/// run_turn 内跨步的状态:turn 级不变的输入与开场算出的量,step 的各
/// 阶段读写。与 [`LoopEngine`] 分开借用——各阶段同时需要引擎状态与它们
struct TurnState<'a> {
    input: &'a str,
    /// 本 turn 真实用户消息的持久 id(宿主预分配,或开场时生成 v7)
    input_id: String,
    images: &'a [liuma_attachment::ImageAttachmentRef],
    files: &'a [liuma_attachment::FileAttachmentRef],
    contexts: &'a [Value],
    /// 本 turn 序号(hooks 的 turn 实参;日志内历史 turn/start 数 + 1)
    hook_turn_no: u64,
    /// 开场算出、随首步真实用户消息之后落档的一次性通告(路由 / 模式
    /// 切换;liuma 既有注入行形态,随日志回放)
    pending_notices: Vec<Value>,
    /// 真实用户消息是否已落档(仅首步,1 条)
    first_user_committed: bool,
    /// 跨步累积的归因锚:首步 = 真实用户消息 seq;后续步若有 steer 认领
    /// 则更新为该步首 steer seq,否则沿用(整个 turn 的请求与折叠都归因
    /// 到触发它的 user/message)
    turn_anchor: u64,
}

impl<'a> TurnState<'a> {
    fn new(inputs: TurnInputs<'a>) -> Self {
        Self {
            input: inputs.input,
            // 消息 id 持久入档(重放稳定;steer/队列条目携带宿主预分配 id,
            // 普通输入在此生成 v7)。记录优先:与事件同一条 commit 路径
            input_id: match inputs.input_id {
                Some(id) => id.to_string(),
                None => uuid::Uuid::now_v7().to_string(),
            },
            images: inputs.images,
            files: inputs.files,
            contexts: inputs.contexts,
            hook_turn_no: 0,
            pending_notices: Vec::new(),
            first_user_committed: false,
            turn_anchor: 0,
        }
    }
}

/// 开场结果:UserPromptSubmit 钩子拒绝 ⇒ turn 以 blocked 收尾、无 step;
/// 否则带上 turn/start 的 seq 进入 step 循环
enum TurnOpening {
    /// 钩子拒绝:turn/end 已落档,运行态已复位
    Blocked(TurnOutcome),
    /// turn/start 的 seq(turn 结果 seq 区间下界)
    Open(u64),
}

/// step 内一个阶段的结果:带着产出「继续」,或取消安全点已温和收尾
/// (turn/end cancelled 已落档)——turn 就此结束,调用方原样返回
enum Proceed<T> {
    /// 阶段完成,产出交给下一步
    Next(T),
    /// 取消安全点已收尾(turn/end cancelled 已落档):turn 就此结束
    Cancelled(TurnOutcome),
}

/// 折叠调用的实参:自动 / 溢出 / 手动三条路径同形,只有触发来源、门槛
/// 与归因锚不同(见 [`LoopEngine::fold_once`])。日志由调用方另传
struct FoldArgs<'a, T> {
    /// 触发来源(审计与台账的归因;与门槛分开)
    trigger: FoldTrigger,
    /// 压力阈值 tokens:Some = 自动(量测低于即跳过),None = 手动
    threshold: Option<u64>,
    /// 保留尾 tokens
    retain: u64,
    transport: &'a mut T,
    header: &'a RequestHeader,
    /// 归因锚(自动 / 溢出 = 触发本 turn 的 user/message;手动 = None)
    anchor: Option<u64>,
    clock: &'a (dyn Fn() -> i64 + Send + Sync),
    sink: &'a mut (dyn FnMut(&EventEnvelope) + Send),
    /// 折叠价值裁定端口(None = 不咨询)
    judge: Option<&'a dyn crate::value_judge::ValueJudge>,
}

/// 一次出网请求的信封:模型可见面(header + messages)。宿主闸门在传输
/// 边界拿同一对入参做内容级校验(E1)
struct Request<'a> {
    header: &'a RequestHeader,
    messages: &'a Value,
}

impl LoopEngine {
    /// 以初始 header 与共享日志构建(闸门与引擎共享同一日志视图)
    pub fn new(header: RequestHeader, log: Arc<Mutex<EventLog>>) -> Self {
        // turn/start 基线计数(per-attach 一次;恢复式锁,后台 panic
        // 不连坐——EventLog 纯内存,poison 不损数据)
        let turn_starts = {
            let mut seeded = 0u64;
            let l = log.lock().unwrap_or_else(|p| p.into_inner());
            l.for_each(|ev| {
                if ev.r#type == "turn/start" {
                    seeded += 1;
                }
            });
            seeded
        };
        Self {
            log,
            phase: Phase::Idle,
            inbox: Vec::new(),
            header,
            logged_header: None,
            cancel: CancelToken::new(),
            steer_buf: None,
            pending_input_source: None,
            fold_threshold_tokens: liuma_compaction::threshold_tokens(
                liuma_compaction::DEFAULT_CONTEXT_WINDOW,
            ),
            fold_retain_tokens: liuma_compaction::retain_tokens(
                liuma_compaction::DEFAULT_CONTEXT_WINDOW,
            ),
            projection: RuntimeContextProjection::new(),
            context_provider: None,
            instructions_provider: None,
            skill_catalog_provider: None,
            skill_gesture_provider: None,
            hook_port: None,
            turn_tail_snapshot: None,
            turn_route: None,
            value_judge: None,
            header_rebuilder: None,
            pending_touches: Vec::new(),
            retry_policy: RetryPolicy::default(),
            random_source: Box::new(uuid_random),
            turn_starts,
        }
    }

    /// 装配重试策略(测试注入短延迟/零次数)
    pub fn set_retry_policy(&mut self, policy: RetryPolicy) {
        self.retry_policy = policy;
    }

    /// 装配每 step header 重建回调(宿主注入;liuma-app 的 header_rebuilder
    /// 形态)。未设置 = 沿用 turn 开始时的 header(原语义)。
    pub fn set_header_rebuilder(&mut self, rebuild: StepHeaderRebuilder) {
        self.header_rebuilder = Some(rebuild);
    }

    /// 装配抖动随机源(测试注入固定样本;默认 uuid v7 随机位)
    pub fn set_random_source(&mut self, source: Box<dyn Fn() -> f64 + Send + Sync>) {
        self.random_source = source;
    }

    /// 装配运行中 turn 的中途输入缓冲(steer;由宿主 worker 创建并共享,
    /// 引擎在 step 边界认领。未设置 = 无 steer 支持,中途输入永不消费)
    pub fn set_steer_buf(&mut self, buf: Arc<Mutex<VecDeque<SteerInput>>>) {
        self.steer_buf = Some(buf);
    }

    /// 设置下一 turn 真实用户消息的来源染色(None = 真实用户)。
    /// 宿主认领带 source 的队列条目时调用;run_turn 落档真实用户消息时
    /// 消费(take)。未设置 = 真实用户,行为与既有路径完全一致。
    pub fn set_input_source(&mut self, source: Option<Value>) {
        self.pending_input_source = source;
    }

    /// 装配会话级 runtime-context 渲染回调(宿主注入;每步调它拿当前
    /// 渲染的 `(current 文本, sections)`,交投影去重后落档为注入 user/message)。
    /// 未设置 = 本会话无 runtime-context 注入。
    pub fn set_context_provider(&mut self, provider: ContextProvider) {
        self.context_provider = Some(provider);
    }

    /// 装配 workspace 指令(AGENTS.md)每步重扫回调(宿主注入)。每步在
    /// runtime 快照之前调用;上一步 file_read/file_edit 触碰的路径作为入参
    /// 传入,供宿主下探后代目录拾取嵌套指令文件。
    pub fn set_instructions_provider(&mut self, provider: InstructionsProvider) {
        self.instructions_provider = Some(provider);
    }

    /// 装配 skill 目录每步回调(宿主注入;liuma-skill SkillCatalogState)。
    /// 未设置 = 本会话无 skill 目录注入(skill 工具不在场时宿主不装:
    /// 目录只在工具视图解析到本注册的 skill 工具时发布)。
    pub fn set_skill_catalog_provider(&mut self, provider: SkillCatalogProvider) {
        self.skill_catalog_provider = Some(provider);
    }

    /// 装配 `/name` 手势注入回调(宿主注入;liuma-skill gesture_payloads)。
    /// 未设置 = 本会话无手势识别。
    pub fn set_skill_gesture_provider(&mut self, provider: SkillGestureProvider) {
        self.skill_gesture_provider = Some(provider);
    }

    /// 挂 hooks 拦截点(宿主装配;None = 无钩子直通)
    pub fn set_hook_port(&mut self, port: Arc<dyn crate::hooks::HookPortObj>) {
        self.hook_port = Some(port);
    }

    /// 挂 turn 边界工作区快照端口(宿主装配;None = turn/end data 恒空)。
    /// Start 相在 turn/start 落档后、End 相在 turn/end 落档前;None 返回
    /// = 静默跳过(非 git 工作区/超时等)
    pub fn set_turn_tail_snapshot(&mut self, port: Arc<dyn crate::turn_tail::TurnTailSnapshotObj>) {
        self.turn_tail_snapshot = Some(port);
    }

    /// 注入会话生效路由(宿主在 attach/`route/selection` 切换后调用;
    /// None = 恢复为不落路由)。仅影响下一次 turn/start 起的事实层落档
    /// 与通告对比,不回溯历史
    pub fn set_turn_route(&mut self, route: Option<Value>) {
        self.turn_route = route;
    }

    /// 日志内最近一条 `turn/start` 的 data.route(路由基线;
    /// None = 该 turn 未落路由或无 turn)。通告对比的取数面
    fn last_turn_route(log: &Mutex<EventLog>) -> Option<Value> {
        // 恢复式取锁:中毒也取回原值(此前 .ok()? 把中毒当成「无基线」,
        // 该回合的 [model changed] 通告被静默跳过)
        let l = log.lock().unwrap_or_else(|p| p.into_inner());
        l.last_matching("turn/start", |ev| {
            ev.data.get("route").is_some_and(|r| r.is_object())
        })
        .and_then(|ev| ev.data.get("route").cloned())
    }

    /// 模式切换旁白文本:上个 `turn/start` 之前最近一条 `session/mode`
    /// 对比当前最近一条,变化才给文案(最后一个请求头描述的是另一
    /// 态才旁白;基线随回合自然推进,恰好一次;崩在 turn/start
    /// 前则下回合重复通告)。基线缺席 = 首回合,不注入——约束段
    /// 自首请求即在 header,无从「告知变化」。
    fn mode_switch_notice(log: &Mutex<EventLog>) -> Option<&'static str> {
        let l = log.lock().unwrap_or_else(|p| p.into_inner());
        let mut baseline: Option<String> = None;
        let mut latest: Option<String> = None;
        for ev in l.iter() {
            match ev.r#type.as_str() {
                "session/mode" => latest = ev.data["mode"].as_str().map(String::from),
                "turn/start" => baseline = latest.clone(),
                _ => {}
            }
        }
        match (baseline.as_deref(), latest.as_deref()) {
            (Some(prev), Some(cur)) if prev != cur => Some(if cur == "plan" {
                "The user switched this session to plan mode."
            } else {
                "The user switched this session back to the default mode."
            }),
            _ => None,
        }
    }

    /// 卸载 hooks 拦截点(热卸载;保存配置即生效路径)
    pub fn clear_hook_port(&mut self) {
        self.hook_port = None;
    }

    /// 挂折叠价值裁定端口(宿主装配;None = 不咨询)
    pub fn set_value_judge(&mut self, port: Arc<dyn crate::value_judge::ValueJudge>) {
        self.value_judge = Some(port);
    }

    /// 卸载折叠价值裁定端口(热卸载;保存配置即生效路径)
    pub fn clear_value_judge(&mut self) {
        self.value_judge = None;
    }

    /// 从既有日志恢复投影 retained(重开会话:runtime-context 快照同源恢复)。
    /// 在引擎持有共享日志后调用。
    pub fn restore_projection(&mut self) {
        let projection = &mut self.projection;
        // 恢复式取锁:中毒也取回原值继续(此前 if let Ok 在中毒时静默
        // 跳过恢复,重开会话的去重/快照态退化且无任何痕迹)
        let l = self.log.lock().unwrap_or_else(|p| p.into_inner());
        // 定向收集(restore 只消费 user/message 与折叠摘要;整表
        // 展开在长会话 ≈ 379MB 瞬时分配,attach 每次都跑)
        let snap = l.collect_of_types(&["user/message", "compaction/summary"]);
        projection.restore(&snap);
    }

    /// 认领所有待处理的中途输入并落档(唯一写入者 = 引擎,单线程保证
    /// splice 与 user/message 的 seq 顺序)。认领时序:
    /// 先记录 inserted splice(pending 累积),再记录认领 splice(removed →
    /// UI claimed 集合),随后逐条 user/message —— 同一 id 贯穿三处,
    /// UI 据此把中途消息渲染为 steering 节点并收回瞬态队列行。
    /// 返回每条 claim 的 (user/message seq, 文本, 是否真实用户)——文本供
    /// `/name` 手势扫描;空 = 无 steer。
    fn claim_steered(
        &self,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<Vec<(u64, String, bool)>, LoopError> {
        let Some(buf) = &self.steer_buf else {
            return Ok(Vec::new());
        };
        let entries: Vec<SteerInput> = {
            // 恢复式取锁:中毒也取回原值认领(此前 map_err 让整回合以
            // 「steer 缓冲锁中毒」中止,缓冲里的中途输入留在原地无人消费)
            let mut b = buf.lock().unwrap_or_else(|p| p.into_inner());
            b.drain(..).collect()
        };
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        Self::commit(
            &self.log,
            EventEnvelope::new(
                "agent/inbox/spliced",
                clock(),
                serde_json::json!({
                    "target": "next-step",
                    "start": 0,
                    "removedCount": 0,
                    "inserted": entries
                        .iter()
                        .map(|e| {
                            liuma_attachment::splice_item(
                                e.id.clone(),
                                e.text.clone(),
                                &e.images,
                                &e.files,
                                e.source.as_ref(),
                            )
                        })
                        .collect::<Vec<_>>(),
                }),
            ),
            sink,
        )?;
        Self::commit(
            &self.log,
            EventEnvelope::new(
                "agent/inbox/spliced",
                clock(),
                serde_json::json!({
                    "target": "next-step",
                    "start": 0,
                    "removedCount": entries.len(),
                    "inserted": [],
                }),
            ),
            sink,
        )?;
        let mut claims = Vec::new();
        for e in &entries {
            let seq = Self::commit(
                &self.log,
                EventEnvelope::new("user/message", clock(), {
                    let mut payload = serde_json::json!({
                        "content": liuma_attachment::message_content(&e.text, &e.images, &e.files),
                        "id": e.id,
                    });
                    // 来源染色:结算通知等宿主注入 steer 时随消息落档
                    if let Some(src) = &e.source {
                        payload["source"] = src.clone();
                    }
                    payload
                }),
                sink,
            )?;
            // plain_user = 真实用户 steer(source 缺省或 kind=user);
            // 宿主注入(结算通知等)不参与 `/name` 手势扫描
            let plain_user = e
                .source
                .as_ref()
                .and_then(|s| s["kind"].as_str())
                .map(|k| k == "user")
                .unwrap_or(true);
            claims.push((seq, e.text.clone(), plain_user));
        }
        Ok(claims)
    }

    /// 调整自动折叠阈值/保留尾 token(测试用;默认按窗口占比)
    pub fn set_fold_thresholds(&mut self, threshold: u64, retain: u64) {
        self.fold_threshold_tokens = threshold;
        self.fold_retain_tokens = retain;
    }

    /// 装配当前模型的上下文窗口(宿主在会话装配/换模型时注入):
    /// 压力阈值与保留尾按窗口占比重算(默认 0.8/0.16)。
    pub fn set_context_window(&mut self, window: u64) {
        self.fold_threshold_tokens = liuma_compaction::threshold_tokens(window);
        self.fold_retain_tokens = liuma_compaction::retain_tokens(window);
    }

    /// 替换请求 header(plan mode 切换后由装配层重建 prompt 注入;
    /// 闸门比对的 header 侧取请求自带 header,切换即生效)
    pub fn set_header(&mut self, header: RequestHeader) {
        self.header = header;
    }

    /// 会话级事件追加(session/mode、plan/approved 等;单边界:
    /// 与 turn 内事件同一条 log+sink 写入路径)
    pub fn commit_session_event(
        &self,
        r#type: &str,
        data: Value,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<u64, LoopError> {
        Self::commit(&self.log, EventEnvelope::new(r#type, clock(), data), sink)
    }

    /// 设置/替换软取消令牌(会话级共享;REPL 每回合 reset)
    pub fn set_cancel(&mut self, token: CancelToken) {
        self.cancel = token;
    }

    /// 当前相位
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// 共享日志(宿主闸门派生用)
    pub fn log(&self) -> Arc<Mutex<EventLog>> {
        Arc::clone(&self.log)
    }

    /// 压缩进度事件(ignorable;相位 = 真实边界 summarize→commit→
    /// done/failed,字符数单调不减,耗时由注入时钟算得)。
    /// UI 进度条的唯一数据源:分子 = 真实已生成正文字符数,分母由
    /// 前端按前缀估算(永不到 100%,完成由 done 宣告)。
    fn progress_event(
        clock: &(dyn Fn() -> i64 + Send + Sync),
        phase: &str,
        chars: usize,
        started_ms: i64,
        range: &liuma_compaction::CompactRange,
        manual: bool,
    ) -> EventEnvelope {
        let now = clock();
        EventEnvelope::new_ignorable(
            "compaction/progress",
            now,
            serde_json::json!({
                "phase": phase,
                "generatedChars": chars as u64,
                "elapsedMs": (now - started_ms).max(0) as u64,
                // 前缀 token 估算 = UI 进度条的分母(摘要长度与折叠前缀
                // 同量级,条因此有真实刻度且永不到 100%)
                "estimatedTokens": range.estimated_tokens,
                "throughSeq": range.through_seq,
                "items": range.fold_len,
                "manual": manual,
            }),
        )
    }

    /// 追加事件:先记录(log + sink)再返回 seq——记录优先
    fn commit(
        log: &Mutex<EventLog>,
        ev: EventEnvelope,
        sink: &mut dyn FnMut(&EventEnvelope),
    ) -> Result<u64, LoopError> {
        // 恢复式取锁:中毒也取回原值继续——EventLog 纯内存,append 自带
        // seq 连续性守卫(LogError::NotContiguous),完整性由结构校验兜底
        // 而非中止回合(此前 map_err 让中毒后的每次写入都以失败退场)
        let mut log = log.lock().unwrap_or_else(|p| p.into_inner());
        let seq = log.append(ev).map_err(|e| LoopError::Log(e.to_string()))?;
        // 构造不变式:刚 append 的 seq 必在日志内(AGENTS.md §1 ①)
        #[allow(clippy::expect_used)]
        let committed = log
            .get(seq)
            .expect("刚 append 的事件必在日志内(宿主不变式)")
            .clone();
        drop(log);
        sink(&committed);
        Ok(seq)
    }

    /// 注入行落档(宿主 provider 产出的载荷统一走这里):缺 id 才补 v7,
    /// 提交无条件。两件事曾纠缠成「缺 id 才提交」——自带 id 的载荷被
    /// 静默丢弃,模型看不到那份指令(回归锁:`streaming_tests::
    /// injected_payload_with_existing_id_is_committed`)。返回注入行 seq
    fn commit_injected(
        log: &Mutex<EventLog>,
        mut payload: Value,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<u64, LoopError> {
        if payload.get("id").and_then(|v| v.as_str()).is_none() {
            payload["id"] = serde_json::json!(uuid::Uuid::now_v7().to_string());
        }
        Self::commit(
            log,
            EventEnvelope::new("user/message", clock(), payload),
            sink,
        )
    }

    /// 流式消费一个请求:transport 逐事件送 channel,主循环 select 逐条
    /// commit + sink(chunk 到达即落档广播 → 前端逐 token)。
    /// 回调侧只捕获 owned tx(零借用,规避 async fn 嵌套闭包生命周期限制
    /// rust#100013);消费侧在主函数帧内逐事件处理。
    ///
    /// 取消安全点在**每个到达事件**上:令牌置位即断流(丢弃 stream
    /// future = HTTP 请求随之中止)并温和收尾——此前只在 step 边界检查,
    /// 长 LLM 流期间取消按钮形同虚设(「点击长时间无响应」)。
    async fn consume_stream<T: LlmTransport + Send>(
        transport: &mut T,
        request: Request<'_>,
        log: &Mutex<EventLog>,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
        acc: &mut StreamAcc,
        cancel: &CancelToken,
    ) -> Result<(), LoopError> {
        let Request { header, messages } = request;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LlmEvent>();
        let stream_fut = transport.stream_events(header, messages, tx);
        tokio::pin!(stream_fut);
        loop {
            tokio::select! {
                r = &mut stream_fut => {
                    // 先排空缓冲尾部事件(整批 transport 在流完成前已全量
                    // 入队;**错误路径同样先排空**——记录优先,断流前已
                    // 到达的 chunk/reasoning 都要落档,重试的丢弃语义据此
                    // 可见),再传播结果
                    let result = r.map_err(LoopError::Transport);
                    while let Ok(ev) = rx.try_recv() {
                        Self::handle_stream_event(ev, log, clock, sink, acc)?;
                    }
                    result?;
                    break;
                }
                ev = rx.recv() => {
                    let Some(event) = ev else { continue };
                    if cancel.is_cancelled() {
                        // 温和收尾(turn/end cancelled 已落档);
                        // stream_fut 随 return 丢弃 → 请求中止
                        return Self::stop_cancelled(log, clock, sink).map(|_| ());
                    }
                    Self::handle_stream_event(event, log, clock, sink, acc)?;
                }
                // 取消是无事件时也要响应的安全点:provider 停顿(没有 chunk
                // 在路上)时 rx.recv() 与 stream_fut 都不置就绪,若只在
                // 事件臂查 cancel,发出「卡住了?」的停顿里点中止会永久悬挂,
                // 引擎不返回 → driver 不推 running:false → UI 动画不停。
                // cancelled() 是 Notify 驱动的 async 臂,取消即唤醒。
                _ = cancel.cancelled() => {
                    // 温和收尾;stream_fut 随 drop 丢弃 → HTTP 请求中止
                    return Self::stop_cancelled(log, clock, sink).map(|_| ());
                }
            }
        }
        Ok(())
    }

    /// 单条流事件处理(chunk 落档 / assistant 物化 / usage 合并)
    fn handle_stream_event(
        event: LlmEvent,
        log: &Mutex<EventLog>,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
        acc: &mut StreamAcc,
    ) -> Result<(), LoopError> {
        match event {
            // 推理增量:逐条落档(ignorable)——Think 行随流生长。
            // 此前累积到首个内容帧才一次性 flush,推理期(数秒,
            // reasoning_effort=high)UI 全空 =「Think 等输出完才显示」
            LlmEvent::Reasoning(delta) => Self::commit(
                log,
                EventEnvelope::new_ignorable(
                    "assistant/reasoning",
                    clock(),
                    serde_json::json!({ "text": delta }),
                ),
                sink,
            )
            .map(|_| ()),
            LlmEvent::Chunk(delta) => {
                acc.assistant_text.push_str(&delta);
                Self::commit(
                    log,
                    EventEnvelope::new_ignorable(
                        "assistant/chunk",
                        clock(),
                        serde_json::json!({ "delta": delta }),
                    ),
                    sink,
                )
                .map(|_| ())
            }
            LlmEvent::AssistantMessage(m) => {
                acc.final_message = Some(m);
                Ok(())
            }
            // 用量:并入调用完成审计(多帧合并;含 transport 附带的 ttft)。
            // prev 非对象(如未守卫的 null 帧)而新值为对象时让位替换
            LlmEvent::Usage(v) => {
                let prev = acc.usage.take();
                acc.usage = Some(match prev {
                    Some(mut prev) => {
                        if let (Some(a), Some(b)) = (prev.as_object_mut(), v.as_object()) {
                            for (k, val) in b {
                                a.insert(k.clone(), val.clone());
                            }
                            prev
                        } else if v.is_object() {
                            v
                        } else {
                            prev
                        }
                    }
                    None => v,
                });
                Ok(())
            }
            // 流内失败帧:此前静默忽略(provider 以数据帧报错时回合假成功,
            // 落空 assistant/message)。记入 acc,流结束后参与重试分类
            LlmEvent::Failure(v) => {
                acc.failure = Some(v);
                Ok(())
            }
            LlmEvent::Done => Ok(()),
        }
    }

    /// 流正常结束后的失败判定:流内失败帧优先,其次空响应
    /// (零 chunk 且零物化消息 = provider 未产出任何可用内容;
    /// 物化消息须有文本或 tool_calls 才算非空——推理烧尽输出预算时
    /// provider 会回「空文本消息」,落档即成历史毒丸,重发被 provider 拒)
    fn post_stream_failure(acc: &StreamAcc) -> Option<TransportError> {
        if let Some(v) = &acc.failure {
            return Some(Self::classify_stream_failure(v));
        }
        let materialized = acc.final_message.as_ref();
        let materialized_empty = materialized.is_some_and(|m| {
            m["content"].as_str().is_none_or(str::is_empty)
                && m["tool_calls"]
                    .as_array()
                    .is_none_or(|calls| calls.is_empty())
        });
        if materialized_empty || (acc.final_message.is_none() && acc.assistant_text.is_empty()) {
            return Some(TransportError::EmptyResponse);
        }
        None
    }

    /// 流内失败帧归类:按帧内 `code` 字段映射既有分类(流内错误
    /// 语义);未知/缺省 → Other(不重试)
    fn classify_stream_failure(v: &Value) -> TransportError {
        let message = v
            .get("message")
            .and_then(|m| m.as_str())
            .map(String::from)
            .unwrap_or_else(|| v.to_string());
        match v.get("code").and_then(|c| c.as_str()).unwrap_or_default() {
            "TRANSPORT" => TransportError::Transport(message),
            "TIMEOUT" => TransportError::Timeout(message),
            "RATE_LIMIT" => TransportError::RateLimit {
                retry_after_ms: v.get("retryAfterMs").and_then(|r| r.as_u64()),
                body: message,
            },
            "EMPTY_RESPONSE" => TransportError::EmptyResponse,
            "SERVER" => TransportError::Server {
                status: v.get("status").and_then(|s| s.as_u64()).unwrap_or(0) as u16,
                body: message,
            },
            "CONTEXT_OVERFLOW" => TransportError::ContextOverflow {
                status: v.get("status").and_then(|s| s.as_u64()).unwrap_or(0) as u16,
                body: message,
            },
            // AUTH/INVALID_REQUEST/未分类:直通不重试
            _ => TransportError::Other(message),
        }
    }

    /// 驱动一个 turn:认领输入 → step 循环 → 空闲收尾。
    ///
    /// 一个 step = 一次模型请求加其触发的工具执行:
    /// assistant 携带 tool_calls → tool/call → 执行(ToolPort)→ tool/result
    /// → 下一 step;无 tool_calls → step/end → turn/end。
    /// 循环无步数上限(模型驱动终止);失控兜底 = 取消令牌
    /// (安全点:step 边界/出网返回后/工具执行前)+ 硬取消。
    ///
    /// `sink` 在每个事件落日志后同步触发(持久化/分发);`clock` 注入时间戳。
    /// 两者要求 Send:网关在独立任务上驱动 serve 循环。
    ///
    /// 错误退场保证:任何 Err(除 Busy)都会落档 `turn/error` 并复位
    /// 运行态(inbox/phase)——否则传输悬挂/失败后日志悬着未闭合的
    /// step/start,且 phase 停留 Running 使后续 turn 永久 Busy。
    /// Cancelled 例外:软取消路径已落档 turn/end(cancelled)。
    pub async fn run_turn<T, TOOLS>(
        &mut self,
        inputs: TurnInputs<'_>,
        transport: &mut T,
        tools: &mut TOOLS,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<TurnOutcome, LoopError>
    where
        T: LlmTransport + crate::summarizer::Summarizer + Send,
        TOOLS: crate::tools::ToolPort,
    {
        if self.phase == Phase::Running {
            return Err(LoopError::Busy);
        }
        match self
            .run_turn_inner(inputs, transport, tools, clock, sink)
            .await
        {
            Ok(outcome) => Ok(outcome),
            Err(e) => {
                if !matches!(e, LoopError::Busy | LoopError::Cancelled) {
                    // 错误码随 turn/error 落档(translate 透传给客方面;
                    // 非传输错误 = 引擎内部问题)
                    let code = match &e {
                        LoopError::Transport(te) => te.code(),
                        _ => "INTERNAL",
                    };
                    let _ = Self::commit(
                        &self.log,
                        EventEnvelope::new(
                            "turn/error",
                            clock(),
                            serde_json::json!({ "error": e.to_string(), "code": code }),
                        ),
                        sink,
                    );
                }
                // Busy = 别人的 turn 在跑,不动状态;其余复位
                // (Cancelled 此前不复位 → 取消后再发永久 Busy,一并修)
                if !matches!(e, LoopError::Busy) {
                    self.inbox.clear();
                    self.phase = Phase::Idle;
                }
                Err(e)
            }
        }
    }

    /// run_turn 主体(错误退场见 [`Self::run_turn`] 文档)。分段:
    /// [`Self::open_turn`] 开场 → step 循环([`Self::inject_step_inputs`]
    /// 步内注入 → [`Self::request_with_retries`] 出网重试 →
    /// [`Self::run_tool_calls`] 工具执行)→ [`Self::close_turn`] 收尾。
    /// 落档顺序是重放契约:五段都只经 [`Self::commit`] 写入,段内顺序与
    /// 拆分前逐一相同
    async fn run_turn_inner<T, TOOLS>(
        &mut self,
        inputs: TurnInputs<'_>,
        transport: &mut T,
        tools: &mut TOOLS,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<TurnOutcome, LoopError>
    where
        T: LlmTransport + crate::summarizer::Summarizer + Send,
        TOOLS: crate::tools::ToolPort,
    {
        let mut turn = TurnState::new(inputs);
        let seq_start = match self.open_turn(&mut turn, tools, clock, sink).await? {
            // 钩子拒绝:turn/end 已落档,运行态已复位
            TurnOpening::Blocked(outcome) => return Ok(outcome),
            TurnOpening::Open(seq_start) => seq_start,
        };

        // 唯一落到收尾的路径是 break(无 tool_calls)
        let final_assistant = loop {
            // 安全点:step 边界(软取消;turn/end 记录 cancelled 归因)
            if self.cancel.is_cancelled() {
                return Self::stop_cancelled(&self.log, clock, sink);
            }
            Self::commit(
                &self.log,
                EventEnvelope::new("step/start", clock(), serde_json::json!({})),
                sink,
            )?;

            self.rebuild_header(tools);
            self.inject_step_inputs(&mut turn, clock, sink).await?;
            // 历史折叠:上下文量测越压力阈值 → 一次性摘要(记录优先:
            // audit → 调用 → compaction/summary 落档;重放读记录不重调)。
            // turn_anchor = 本 turn 首条 claimed 的归因锚。
            Self::fold_once(
                &self.log,
                FoldArgs {
                    trigger: FoldTrigger::Auto,
                    threshold: Some(self.fold_threshold_tokens),
                    retain: self.fold_retain_tokens,
                    transport: &mut *transport,
                    header: &self.header,
                    anchor: Some(turn.turn_anchor),
                    clock,
                    sink: &mut *sink,
                    judge: self.value_judge.as_deref(),
                },
            )
            .await?;

            // 模型可见消息 = 日志投影 + 显式策略栈(裁剪/折叠;唯一来源,
            // 闸门期望侧共用同一函数——不变式比对的两侧同一实现)。
            // 溢出重试会在折叠后重新派生,故为 mut。
            let mut messages = self.visible_messages()?;

            let acc = match self
                .request_with_retries(&turn, transport, clock, sink, &mut messages)
                .await?
            {
                Proceed::Next(acc) => acc,
                // 取消安全点已温和收尾(turn/end cancelled 已落档)
                Proceed::Cancelled(outcome) => return Ok(outcome),
            };
            let message_content = acc
                .final_message
                .as_ref()
                .map(|m| m["content"].as_str().unwrap_or_default().to_string())
                .unwrap_or_else(|| acc.assistant_text.clone());
            let tool_calls: Vec<Value> = acc
                .final_message
                .as_ref()
                .and_then(|m| m["tool_calls"].as_array().cloned())
                .unwrap_or_default();

            // assistant/message:内容 + tool_calls(派生面透传,记录 ⟺ 可见)
            // assistant/message 落档携带持久消息 id(v7;消息反馈定位 key;
            // 不兼容旧日志,开发期只做最优实现)
            let mut message_data = serde_json::json!({
                "content": message_content,
                "id": uuid::Uuid::now_v7().to_string(),
            });
            if !tool_calls.is_empty() {
                message_data["tool_calls"] = serde_json::json!(tool_calls);
            }
            let assistant_seq = Self::commit(
                &self.log,
                EventEnvelope::new("assistant/message", clock(), message_data),
                sink,
            )?;

            if tool_calls.is_empty() {
                // 流式期间到达的 steer / Stop 钩子要求继续:turn 延续下一 step
                if self.turn_continues(&turn, clock, sink).await? {
                    continue;
                }
                break message_content; // 模型不再调用工具:turn 收尾(正常终止,无步数上限)
            }
            // 有工具调用则继续下一 step(循环无上限,取消令牌是失控兜底)
            match self
                .run_tool_calls(&turn, tools, clock, sink, assistant_seq, &tool_calls)
                .await?
            {
                Proceed::Next(()) => {}
                // 工具执行前的取消安全点已温和收尾
                Proceed::Cancelled(outcome) => return Ok(outcome),
            };
            Self::commit(
                &self.log,
                EventEnvelope::new("step/end", clock(), serde_json::json!({})),
                sink,
            )?;
        };
        self.close_turn(clock, sink, seq_start, final_assistant)
            .await
    }

    /// 开场:入队 → 置运行态 → 工具声明注入 header → 路由 / 模式切换
    /// 通告(挂起到首步)→ turn/start → 工作区快照基线 → UserPromptSubmit
    /// 钩子。turn 序号与 Translator 计数同源
    async fn open_turn<TOOLS>(
        &mut self,
        turn: &mut TurnState<'_>,
        tools: &mut TOOLS,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<TurnOpening, LoopError>
    where
        TOOLS: crate::tools::ToolPort,
    {
        self.inbox.push(turn.input.to_string());
        self.phase = Phase::Running;
        // 工具声明随 turn 注入 header(工具集来自宿主装配,不是会话日志派生)
        self.header.tools = tools.specs();

        // 路由事实层 + [model changed] 通告:
        // 基线 = 日志内最近一条已落档 turn/start 的 route,对比本回合生效
        // 路由——provider+model 变化才注入,首轮(基线缺席)= initial 不
        // 注入。基线随本回合 turn/start.route 自然推进,崩在 turn/start
        // 前则下回合重复通告(failure before header persistence
        // repeats the notice)
        let turn_route = self.turn_route.clone();
        let baseline_route = Self::last_turn_route(&self.log);
        let pending_notices = &mut turn.pending_notices;
        if let (Some(prev), Some(next)) = (&baseline_route, &turn_route)
            && prev != next
        {
            pending_notices.push(serde_json::json!({
                "content": [{ "type": "text", "text": format!(
                    "[model changed: assistant turns above this point were generated by {}; the session continues with {}]",
                    route_label(prev, next),
                    route_label(next, prev),
                ) }],
                "source": { "kind": "model-selection", "form": "notice" },
            }));
        }
        // 模式切换通告:上个回合之后
        // session/mode 变过 → 一次性旁白,模型被准确告知约束面何时变化。
        // 文本必须走 content 数组:message_from_event 只投影 data["content"]
        // 进模型面,顶层 text 形状 = 模型收到 content:null(UI 预览同样空白)
        if let Some(text) = Self::mode_switch_notice(&self.log) {
            pending_notices.push(serde_json::json!({
                "content": [{ "type": "text", "text": text }],
                "source": { "kind": "plan-mode", "form": "notice" },
            }));
        }
        let start_data = match &turn_route {
            Some(r) => serde_json::json!({ "route": r }),
            None => serde_json::json!({}),
        };
        let seq_start = Self::commit(
            &self.log,
            EventEnvelope::new("turn/start", clock(), start_data),
            sink,
        )?;
        // 工作区快照基线(宿主端口;返回值忽略——基线状态实现方自管)
        if let Some(port) = &self.turn_tail_snapshot {
            port.snapshot(crate::turn_tail::TurnTailPhase::Start).await;
        }

        // UserPromptSubmit 钩子:turn/start 落档后、
        // step/start 前;拒绝 ⇒ turn 以 blocked 收尾、无 step(事件序:
        // turn/start → hook对 → turn/end)。hook 对由实现方落档。
        // turn 序号与 Translator 计数同源:日志内历史 turn/start 数
        // (本 turn 的 turn/start 已落档并递增维护字段,计数即本 turn
        // 序号——原全日志 filter().count() 每轮 O(n))
        self.turn_starts += 1;
        turn.hook_turn_no = self.turn_starts;
        if let Some(hooks) = &self.hook_port
            && let crate::hooks::PreStepVerdict::Reject =
                hooks.on_prompt_submit(turn.input, turn.hook_turn_no).await
        {
            let seq_end = Self::commit(
                &self.log,
                EventEnvelope::new("turn/end", clock(), serde_json::json!({})),
                sink,
            )?;
            self.inbox.clear();
            self.phase = Phase::Idle;
            return Ok(TurnOpening::Blocked(TurnOutcome {
                assistant_message: String::new(),
                seq_range: (seq_start, seq_end),
            }));
        }
        Ok(TurnOpening::Open(seq_start))
    }

    /// 每 step 重建 header(非 async;工具声明重建后由引擎重注)
    fn rebuild_header<TOOLS>(&mut self, tools: &mut TOOLS)
    where
        TOOLS: crate::tools::ToolPort,
    {
        // 每 step 重建 header(per-request 组装):turn 中途落档的
        // 状态事件(计划批准切 standard)立即生效于下一步提示词段。
        // 工具声明不来自日志——重建后由引擎重注。恢复式取锁(中毒也
        // 取回原值重建;此前 .ok() 把中毒当成「无重建器」)。
        let rebuilt = match self.header_rebuilder.as_ref() {
            Some(rebuild) => {
                let l = self.log.lock().unwrap_or_else(|p| p.into_inner());
                Some(rebuild(&l))
            }
            None => None,
        };
        if let Some(header) = rebuilt {
            self.header = header;
            self.header.tools = tools.specs();
        }
    }

    /// 步内注入(step/start 之后):steer 认领 → 真实用户消息(仅首步)
    /// → 宿主 provider 的各路注入行,全部落档为 user/message
    async fn inject_step_inputs(
        &mut self,
        turn: &mut TurnState<'_>,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<(), LoopError> {
        // step/start 之后:①认领 steer(claimed)→ ②真实用户消息(仅首步,
        // 1 条)→ ③注入上下文(每步经 projection,
        // 文本变才生成)。全部落档为 user/message。
        // 同一步内 steer claims 先、真实用户次(drain 顺序:
        // next-step 先,next-turn 后)。
        // 本步用户面文本(真实用户消息)随步收集,供 `/name` 手势
        // 扫描(step 末统一处理;宿主注入的染色消息不参与)。
        let mut step_user_texts: Vec<String> = Vec::new();
        let steer_claims = self.claim_steered(clock, sink)?;
        if let Some((first, _, _)) = steer_claims.first() {
            turn.turn_anchor = *first;
        }
        for (_, text, plain) in &steer_claims {
            if *plain {
                step_user_texts.push(text.clone());
            }
        }
        if !turn.first_user_committed {
            // 真实用户消息(仅首步):作为本步 claimed 一员,step/start 后落档。
            // 来源染色:宿主认领带 source 的条目(结算通知)时随
            // 消息落档;缺省 = 真实用户,载荷不带 source(与既有日志同形)。
            let tinted = self.pending_input_source.take();
            let plain_user = tinted
                .as_ref()
                .and_then(|s| s["kind"].as_str())
                .map(|k| k == "user")
                .unwrap_or(true);
            let mut user_payload = serde_json::json!({
                "content": liuma_attachment::message_content(turn.input, turn.images, turn.files),
                "id": turn.input_id,
            });
            if let Some(src) = tinted {
                user_payload["source"] = src;
            }
            let user_seq = Self::commit(
                &self.log,
                EventEnvelope::new("user/message", clock(), user_payload),
                sink,
            )?;
            // 路由/模式切换通告(一次性,紧跟用户输入;追加为
            // pre-step 末条,liuma 既有注入行形态落档,随日志回放)
            for payload in std::mem::take(&mut turn.pending_notices) {
                Self::commit_injected(&self.log, payload, clock, sink)?;
            }
            turn.first_user_committed = true;
            if plain_user {
                step_user_texts.push(turn.input.to_string());
            }
            // 若本步无 steer,真实用户消息即本 turn 首条 claimed(锚点);
            // 有 steer 则保持 steer 为首锚。
            if turn.turn_anchor == 0 {
                turn.turn_anchor = user_seq;
            }
        }
        // 注入上下文(每步判断;文本变才生成)。
        // step 级投影每步调用;此处为当前 turn 级 contexts 透传。
        for ctx in turn.contexts {
            let mut payload = ctx.clone();
            if payload.get("source").is_none() {
                payload["source"] = serde_json::json!({ "kind": "context" });
            }
            Self::commit_injected(&self.log, payload, clock, sink)?;
        }

        // workspace 指令注入(每步重扫;紧跟用户输入、先于
        // runtime context)。差分/缓存/预算在
        // 宿主 InstructionRuntimeState;触碰路径随本次消费传入。
        if let Some(provider) = &self.instructions_provider {
            let touches = std::mem::take(&mut self.pending_touches);
            if let Some(payload) = provider(&touches) {
                Self::commit_injected(&self.log, payload, clock, sink)?;
            }
        }

        // 投影快照注入(每步;文本变才生成)。
        // runtime 快照(sandbox/approval 策略)经宿主渲染回调交投影去重;
        // 用户主动注入的 contexts 走上面的循环,两者独立。
        if let Some(provider) = &self.context_provider
            && let Some((current, sections)) = provider()
        {
            // 折叠遮蔽命中 retained 时先失效(读日志判定;refresh_fold
            // 只看 compaction/summary,定向收集免整表展开)。守卫限定
            // 在块内:下方 commit 会再次取同一把锁,同线程重入即死锁
            {
                let l = self.log.lock().unwrap_or_else(|p| p.into_inner());
                let snap = l.collect_of_types(&["compaction/summary"]);
                self.projection.refresh_fold(&snap);
            }
            if let Some((payload, _text)) = self.projection.project(&current, &sections) {
                let injected_seq = Self::commit_injected(&self.log, payload, clock, sink)?;
                // 观察注入事件,retained 更新为新快照(seq/text)
                let l = self.log.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(ev) = l.get(injected_seq) {
                    self.projection.observe_event(&ev);
                }
            }
        }

        // skill 目录注入(每步;宿主 digest 幂等,变化才 Some)。排
        // runtime 快照之后、手势之前——序:背景(workspace 规则、
        // runtime 策略、目录)在前。仅首个 pre-step 发布 + 变化整条
        // 替换;「模型只见一份」由 liuma-session 派生层保留最新一条达成。
        if let Some(provider) = &self.skill_catalog_provider
            && let Some(payload) = provider()
        {
            Self::commit_injected(&self.log, payload, clock, sink)?;
        }

        // skill 手势注入(仅本步有真实用户消息时;载荷排在全部注入
        // 最后——模型要执行的材料最贴近它的回答)。
        if let Some(provider) = &self.skill_gesture_provider
            && !step_user_texts.is_empty()
        {
            for payload in provider(&step_user_texts) {
                Self::commit_injected(&self.log, payload, clock, sink)?;
            }
        }

        Ok(())
    }

    /// 出网,失败自动重试(每次尝试一对 audit/call request /
    /// request-done;上下文超长先强制折叠再重试一次)。
    /// `messages` 是请求面:溢出折叠后原地刷新
    async fn request_with_retries<T>(
        &mut self,
        turn: &TurnState<'_>,
        transport: &mut T,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
        messages: &mut Value,
    ) -> Result<Proceed<StreamAcc>, LoopError>
    where
        T: LlmTransport + crate::summarizer::Summarizer + Send,
    {
        // E5 审计:跨边界调用(llm 出网)记录优先——先落日志再出网,
        // 归因指向触发本 turn 的 user/message。
        // 出网(失败自动重试):每次尝试一对
        // audit/call request/request-done。可重试失败(TRANSPORT/TIMEOUT/
        // SERVER/RATE_LIMIT/空响应/流内失败帧)→ llm/retry 落档 → 可取消
        // 退避 → llm/retry-started → 重发同一步完整请求;不可重试或耗尽
        // → LoopError 退场(run_turn 统一落 turn/error)。
        // 记录优先的偏差处置:失败尝试已落档的部分 chunk 由
        // assistant/stream-reset(ignorable)标记丢弃,投影与重放据此
        // 清空残段(日志只追加,重发前以丢弃标记达成同一可见语义)。
        let mut acc = StreamAcc::default();
        let mut attempt: u32 = 0;
        // 上下文超长强制压缩后重试(每步一次)
        let mut overflow_retried = false;
        loop {
            attempt += 1;
            // 信封变更时附带完整快照(systemPrompt 全文 + tools 全量目录;
            // 不变则省略防膨胀):轨迹 SYSTEM 详情(System Prompt/Tools/
            // Diff)与工具 Schema 页的数据面(headerEquals 去重:
            // 重试的请求信封不变,自然去重)
            let envelope_changed = self.logged_header.as_ref() != Some(&self.header);
            let mut audit_detail = serde_json::json!({
                "model": self.header.model,
                "messages": messages.as_array().map(|a| a.len()).unwrap_or(0),
                // 请求 Options 面板(轨迹详情)数据源:推理等级
                "reasoningEffort": self.header.reasoning_effort,
                // 上下文构成面板数据源(UI ContextMeter 分段条):
                // system/tools 字符长度,重放可复算,不随实现丢失
                "systemChars": self.header.system.chars().count(),
                "toolsChars": serde_json::to_string(&self.header.tools)
                    .map(|s| s.chars().count())
                    .unwrap_or(0),
            });
            if envelope_changed {
                audit_detail["systemPrompt"] = serde_json::json!(self.header.system);
                audit_detail["tools"] = serde_json::json!(self.header.tools);
                self.logged_header = Some(self.header.clone());
            }
            Self::commit(
                &self.log,
                audit_call_event(
                    clock(),
                    BOUNDARY_LLM,
                    "request",
                    audit_detail,
                    vec![turn.turn_anchor],
                ),
                sink,
            )?;

            // 出网:宿主闸门在此做内容级校验(E1)。
            // 流式路径:transport 逐事件回调,每个 chunk 立即落档 + sink → 前端逐 token
            let llm_t0 = clock();
            let consumed = Self::consume_stream(
                transport,
                Request {
                    header: &self.header,
                    messages: &*messages,
                },
                &self.log,
                clock,
                sink,
                &mut acc,
                &self.cancel,
            )
            .await;
            let llm_duration_ms = clock() - llm_t0;
            // Cancelled 直通必须先于下方取消安全点:consume_stream 的
            // 取消臂已温和收尾(turn/end 已落档),安全点若对同一次取消
            // 再收一次 = 日志相邻两条 turn/end(同毫秒同数据),桌面
            // 「已中断」行重复显示
            if matches!(consumed, Err(LoopError::Cancelled)) {
                return Err(LoopError::Cancelled);
            }
            // 安全点:出网返回后(取消在等待期间触发、流恰好正常结束
            // 的窗口;内层未收尾时由这里收)
            if self.cancel.is_cancelled() {
                return Ok(Proceed::Cancelled(Self::stop_cancelled(
                    &self.log, clock, sink,
                )?));
            }

            // 终态失败归一:传输错误直取;流正常结束但带失败帧/零内容
            // → 分类判定(此前 Failure 静默忽略、空流落空 assistant/message)
            let failure = match consumed {
                Ok(()) => Self::post_stream_failure(&acc),
                Err(LoopError::Transport(f)) => Some(f),
                // 取消/日志错误与重试无关,直通退场
                Err(e) => return Err(e),
            };
            let Some(failure) = failure else {
                // E5 审计:调用完成记录(时长 + 用量;与出网前意图记录成对)
                let mut done_detail = serde_json::json!({
                    "model": self.header.model,
                    "durationMs": llm_duration_ms,
                });
                if let Some(u) = &acc.usage {
                    done_detail["usage"] = u.clone();
                }
                Self::commit(
                    &self.log,
                    audit_call_event(
                        clock(),
                        BOUNDARY_LLM,
                        "request-done",
                        done_detail,
                        vec![turn.turn_anchor],
                    ),
                    sink,
                )?;
                break;
            };

            // 失败态 request-done:失败尝试留痕(错误码;无用量)
            Self::commit(
                &self.log,
                audit_call_event(
                    clock(),
                    BOUNDARY_LLM,
                    "request-done",
                    serde_json::json!({
                        "model": self.header.model,
                        "durationMs": llm_duration_ms,
                        "error": failure.code(),
                    }),
                    vec![turn.turn_anchor],
                ),
                sink,
            )?;
            // 上下文超长:先强制压缩(无压力门槛;失败的自动路径降级
            // 跳过)再重试同一请求一次。
            // 压不出内容 → 落到下面的常规决策(该分类不盲重试 → 放行
            // 原错误)。记录顺序:compaction 审计+summary 先落,再落
            // 重试行(llm/retry + retry-started,delayMs=0 即时)。
            if failure.is_context_overflow() && !overflow_retried {
                overflow_retried = true;
                let outcome = Self::fold_once(
                    &self.log,
                    FoldArgs {
                        trigger: FoldTrigger::Overflow,
                        threshold: Some(0), // 阈值 0 = 必然越过门槛
                        retain: self.fold_retain_tokens,
                        transport: &mut *transport,
                        header: &self.header,
                        anchor: Some(turn.turn_anchor),
                        clock,
                        sink: &mut *sink,
                        judge: self.value_judge.as_deref(),
                    },
                )
                .await?;
                if let FoldOutcome::Folded { .. } = outcome {
                    if acc.has_streamed_content() {
                        Self::commit(
                            &self.log,
                            EventEnvelope::new_ignorable(
                                "assistant/stream-reset",
                                clock(),
                                serde_json::json!({}),
                            ),
                            sink,
                        )?;
                    }
                    acc = StreamAcc::default();
                    *messages = self.visible_messages()?;
                    Self::commit(
                        &self.log,
                        EventEnvelope::new(
                            "llm/retry",
                            clock(),
                            serde_json::json!({
                                "retry": 1,
                                "maxRetries": 1,
                                "delayMs": 0,
                                "code": failure.code(),
                                "message": failure.to_string(),
                                "reason": "context-overflow",
                            }),
                        ),
                        sink,
                    )?;
                    Self::commit(
                        &self.log,
                        EventEnvelope::new(
                            "llm/retry-started",
                            clock(),
                            serde_json::json!({ "retry": 1 }),
                        ),
                        sink,
                    )?;
                    continue;
                }
            }
            // 重试决策:第 attempt 次失败 → 第 attempt 次重试;
            // None = 不可重试分类或已耗尽 → 放行错误
            let retry_no = attempt;
            let random = (self.random_source)();
            let Some(delay) = self.retry_policy.decide(&failure, retry_no, random) else {
                return Err(LoopError::Transport(failure));
            };
            // 残段丢弃标记:失败尝试已落档内容帧时通知投影/重放清空,
            // 随后累积态整体重置(成功尝试的文本不得叠加残段)
            if acc.has_streamed_content() {
                Self::commit(
                    &self.log,
                    EventEnvelope::new_ignorable(
                        "assistant/stream-reset",
                        clock(),
                        serde_json::json!({}),
                    ),
                    sink,
                )?;
            }
            acc = StreamAcc::default();
            let delay_ms = delay.as_millis() as u64;
            Self::commit(
                &self.log,
                EventEnvelope::new(
                    "llm/retry",
                    clock(),
                    serde_json::json!({
                        "retry": retry_no,
                        "maxRetries": self.retry_policy.max_retries,
                        "delayMs": delay_ms,
                        "code": failure.code(),
                        "message": failure.to_string(),
                    }),
                ),
                sink,
            )?;
            // 可取消退避:等待中点「停止」= 立即中止重试转 aborted
            let cancel = self.cancel.clone();
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = cancel.cancelled() => {
                    return Ok(Proceed::Cancelled(Self::stop_cancelled(
                        &self.log, clock, sink,
                    )?));
                }
            }
            Self::commit(
                &self.log,
                EventEnvelope::new(
                    "llm/retry-started",
                    clock(),
                    serde_json::json!({ "retry": retry_no }),
                ),
                sink,
            )?;
        }

        Ok(Proceed::Next(acc))
    }

    /// 无工具调用的 step 之后 turn 是否延续:流式期间到达的 steer 非空
    /// 则延续(认领后模型再跑一轮);否则问 Stop 钩子——continue ⇒
    /// reason 压入引擎 steer 通道并续跑下一步(下一轮 claim_steered 认领;
    /// 不做 loop guard——stop_hook_active 恒 false,钩子自限)
    async fn turn_continues(
        &self,
        turn: &TurnState<'_>,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<bool, LoopError> {
        if !self.claim_steered(clock, sink)?.is_empty() {
            return Ok(true);
        }
        if let Some(hooks) = &self.hook_port
            && let crate::hooks::StopVerdict::Continue { reason } =
                hooks.on_stop(turn.hook_turn_no).await
            && let Some(buf) = &self.steer_buf
        {
            buf.lock()
                .unwrap_or_else(|p| p.into_inner())
                .push_back(SteerInput {
                    id: uuid::Uuid::now_v7().to_string(),
                    text: reason,
                    images: Vec::new(),
                    files: Vec::new(),
                    source: Some(serde_json::json!({
                        "kind": "plugin",
                        "plugin": "hooks",
                        "form": "stop-hook",
                    })),
                });
            return Ok(true);
        }
        Ok(false)
    }

    /// 工具执行(在本 step 内:tool/call → 执行 → tool/result → 钩子
    /// 注入 → 工具状态事件)。审计归因指向携带 tool_calls 的
    /// assistant/message;工具的持久状态事件(todo/write 等)仍经
    /// [`Self::commit`] 追加
    async fn run_tool_calls<TOOLS>(
        &mut self,
        turn: &TurnState<'_>,
        tools: &mut TOOLS,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
        assistant_seq: u64,
        tool_calls: &[Value],
    ) -> Result<Proceed<()>, LoopError>
    where
        TOOLS: crate::tools::ToolPort,
    {
        // 工具执行在本 step 内:tool/call → 执行 → tool/result
        for call in tool_calls {
            let mut request = crate::tools::ToolCallRequest {
                name: call["name"].as_str().unwrap_or_default().to_string(),
                arguments: call["arguments"].clone(),
                id: String::new(),
            };
            // call 侧渲染意图(运行中意图,如 file_edit 的 old/new
            // diff);视图随事件持久化,回放与新会话恒等
            let mut call_data = serde_json::json!({
                "name": request.name,
                "arguments": request.arguments,
            });
            if let Some(view) = tools.present_call(&request)
                && let Ok(v) = serde_json::to_value(&view)
            {
                call_data["view"] = v;
            }
            let call_seq = Self::commit(
                &self.log,
                EventEnvelope::new("tool/call", clock(), call_data),
                sink,
            )?;
            // 行键回填:tool/call 日志 seq 即调用身份(ask 迟到应答、
            // 桌面工具行以此关联)
            request.id = call_seq.to_string();
            // 安全点:工具执行前(取消则本 turn 温和收尾)
            if self.cancel.is_cancelled() {
                return Ok(Proceed::Cancelled(Self::stop_cancelled(
                    &self.log, clock, sink,
                )?));
            }
            // PreToolUse 钩子:tool/call 落档后、
            // 执行前;deny ⇒ 工具不执行,isError 结果回灌(hook 对已由
            // 实现方落档,先于本结果)。
            let hook_output_override: Option<crate::tools::ToolOutput> =
                if let Some(hooks) = &self.hook_port {
                    match hooks.pre_tool(&request, turn.hook_turn_no).await {
                        crate::hooks::PreToolVerdict::Proceed => None,
                        crate::hooks::PreToolVerdict::Deny { reason } => {
                            Some(crate::tools::ToolOutput {
                                output: format!("Error: {reason}"),
                                success: false,
                                ..Default::default()
                            })
                        }
                    }
                } else {
                    None
                };
            // deny 短路整个工具管线——被拒调用不再触发
            // PostToolUse 监听。
            let hook_pre_denied = hook_output_override.is_some();
            let tool_t0 = clock();
            let mut output = match hook_output_override {
                Some(denied) => denied,
                None => tools.execute(&request).await,
            };
            let tool_duration_ms = clock() - tool_t0;
            // PostToolUse 钩子:结果产出后、
            // tool/result 落档前;block ⇒ 结果改写(feedback,isError);
            // inject ⇒ 结果照落,其后追加染色上下文行(mislabel
            // guard:kind=plugin)。
            let mut hook_inject: Option<Value> = None;
            if let Some(hooks) = &self.hook_port
                && !hook_pre_denied
            {
                match hooks.post_tool(&request, &output, turn.hook_turn_no).await {
                    crate::hooks::PostToolVerdict::Pass => {}
                    crate::hooks::PostToolVerdict::Block { feedback } => {
                        output = crate::tools::ToolOutput {
                            output: feedback,
                            success: false,
                            ..Default::default()
                        };
                    }
                    crate::hooks::PostToolVerdict::Inject { text } => {
                        hook_inject = Some(serde_json::json!({
                            "id": uuid::Uuid::now_v7().to_string(),
                            "content": text,
                            "source": {
                                "kind": "plugin",
                                "plugin": "hooks",
                                "form": "post-tool-context",
                            },
                        }));
                    }
                }
            }
            // E5 审计:工具执行前记录,归因指向携带 tool_calls 的 assistant/message
            Self::commit(
                &self.log,
                audit_call_event(
                    clock(),
                    BOUNDARY_TOOL,
                    &request.name,
                    serde_json::json!({ "call": call_seq }),
                    vec![assistant_seq],
                ),
                sink,
            )?;
            // 指令触碰记账:文件读/写的路径入队,下一步组合指令时下探
            // 后代目录(收集在 tools/result、统一投影在 step/end,时序等价)
            if matches!(
                request.name.as_str(),
                "file_read" | "file_edit" | "read" | "write" | "edit"
            ) && let Some(path) = request
                .arguments
                .get("path")
                .or_else(|| request.arguments.get("file_path"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                self.pending_touches.push(path.to_string());
            }
            let mut result_data = serde_json::json!({
                "call": call_seq,
                // provider 的调用标识(wire 方言 tool_call_id 适配用)
                "id": call["id"].as_str().unwrap_or_default(),
                "output": output.output,
                "success": output.success,
            });
            // result 侧渲染意图(终端退出详情/读窗口/搜索分组/diff
            // 事实);在场才写,非视图工具零噪音
            if let Some(view) = &output.view
                && let Ok(v) = serde_json::to_value(view)
            {
                result_data["view"] = v;
            }
            // 结果图片(MCP 图片桥);非空才写(零噪音惯例)
            if !output.images.is_empty()
                && let Ok(imgs) = serde_json::to_value(&output.images)
            {
                result_data["images"] = imgs;
            }
            Self::commit(
                &self.log,
                EventEnvelope::new("tool/result", clock(), result_data),
                sink,
            )?;
            // E5 审计:工具完成记录(时长;状态栏数据源)
            Self::commit(
                &self.log,
                audit_call_event(
                    clock(),
                    BOUNDARY_TOOL,
                    &request.name,
                    serde_json::json!({
                        "call": call_seq,
                        "durationMs": tool_duration_ms,
                    }),
                    vec![assistant_seq],
                ),
                sink,
            )?;
            // PostToolUse 上下文注入(context-only 委托折叠):
            // 染色 user/message 落在 tool/result 之后、
            // 模型下一请求前(derive 可见面按 seq 序)
            if let Some(payload) = hook_inject.take() {
                Self::commit_injected(&self.log, payload, clock, sink)?;
            }
            // 工具的持久状态事件(todo/write 等):仍经唯一写入口追加
            for (state_type, state_data) in tools.take_state_events() {
                Self::commit(
                    &self.log,
                    EventEnvelope::new(&state_type, clock(), state_data),
                    sink,
                )?;
            }
        }
        Ok(Proceed::Next(()))
    }

    /// 收尾:循环后的 step/end → 工作区变更载荷 → turn/end → 运行态复位
    async fn close_turn(
        &mut self,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
        seq_start: u64,
        final_assistant: String,
    ) -> Result<TurnOutcome, LoopError> {
        Self::commit(
            &self.log,
            EventEnvelope::new("step/end", clock(), serde_json::json!({})),
            sink,
        )?;
        // 工作区变更载荷(宿主端口;Some 并入 turn/end data,随事件
        // 流到桌面投影的交付变更层。取消/错误退场不携带——那边不建
        // TurnTail,载荷无处可挂)
        let mut end_data = serde_json::json!({});
        if let Some(port) = &self.turn_tail_snapshot
            && let Some(changes) = port.snapshot(crate::turn_tail::TurnTailPhase::End).await
        {
            end_data = changes;
        }
        let seq_end = Self::commit(
            &self.log,
            EventEnvelope::new("turn/end", clock(), end_data),
            sink,
        )?;

        self.inbox.clear();
        self.phase = Phase::Idle;
        Ok(TurnOutcome {
            assistant_message: final_assistant,
            seq_range: (seq_start, seq_end),
        })
    }

    /// 重新派生模型可见消息(折叠/溢出重试后刷新请求面;与出网前同源)
    fn visible_messages(&self) -> Result<Value, LoopError> {
        // 恢复式取锁:中毒也取回原值(此前 map_err 让中毒后的请求面派生
        // 恒以失败退场)
        let log = self.log.lock().unwrap_or_else(|p| p.into_inner());
        let snap: Vec<EventEnvelope> = log.iter().collect();
        Ok(derive_visible_messages(snap.iter()))
    }

    /// 手动压缩(/compact;非 turn 维护任务,由驱动
    /// 在 turn 间隙调用)。显式要求即压(无压力阈值门槛),其余与自动
    /// 折叠同路径(量测/选段/摘要/落档);失败上抛。`Skipped` = 无可压缩。
    pub async fn compact_now<T>(
        &mut self,
        transport: &mut T,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<FoldOutcome, LoopError>
    where
        T: LlmTransport + crate::summarizer::Summarizer,
    {
        Self::fold_once(
            &self.log,
            FoldArgs {
                trigger: FoldTrigger::Manual,
                threshold: None,
                retain: self.fold_retain_tokens,
                transport,
                header: &self.header,
                anchor: None,
                clock,
                sink,
                judge: self.value_judge.as_deref(),
            },
        )
        .await
    }

    /// 折叠共用实现,自动(step 内压力判定)与溢出(出网失败后强制)都
    /// 经此入口:`FoldArgs::threshold` Some = 自动(量测低于即跳过;摘要
    /// 失败降级跳过),None = 手动(无门槛;失败上抛)。`FoldArgs::anchor`
    /// = 归因锚(手动无 turn,审计不带 source);`trigger` = 触发来源
    /// (审计与台账的归因;与门槛分开,溢出与自动因此不同形)。
    /// `judge` = 折叠价值裁定端口(None = 不咨询;fail-open 见
    /// [`crate::value_judge`])。
    async fn fold_once<T>(
        log: &Mutex<EventLog>,
        args: FoldArgs<'_, T>,
    ) -> Result<FoldOutcome, LoopError>
    where
        T: LlmTransport + crate::summarizer::Summarizer,
    {
        let FoldArgs {
            trigger,
            threshold,
            retain,
            transport,
            header,
            anchor: user_seq,
            clock,
            sink,
            judge,
        } = args;
        let events: Vec<EventEnvelope> = {
            let l = log.lock().unwrap_or_else(|p| p.into_inner());
            l.iter().collect()
        };
        let visible = derive_visible_messages(events.iter());
        let derived_chars = visible.to_string().chars().count() as u64;
        let measure = liuma_compaction::measure_tokens(&events, derived_chars);
        if threshold.is_some_and(|t| measure < t) {
            return Ok(FoldOutcome::Skipped);
        }
        // 手动(threshold=None)= 显式要求即压:预算吞掉全部 live 历史时
        // 退回「保留当前这一轮」,不因会话还没长到窗口占比而拒
        let range = if threshold.is_none() {
            liuma_compaction::select_range_manual(&events, retain)
        } else {
            liuma_compaction::select_range(&events, retain)
        };
        let Some(range) = range else {
            return Ok(FoldOutcome::Skipped);
        };
        let Some(arr) = visible.as_array() else {
            return Ok(FoldOutcome::Skipped);
        };
        if range.prefix_len == 0 || range.prefix_len > arr.len() {
            return Ok(FoldOutcome::Skipped); // 前缀越界(悬空占位等派生差;不折叠保守处理)
        }

        // 记录优先:审计先落(一次性调用;自动归因当前 user/message)
        Self::commit(
            log,
            audit_call_event(
                clock(),
                BOUNDARY_LLM,
                "compaction",
                serde_json::json!({
                    // 压力量测(台账的 pressure_tokens)
                    "tokens": measure,
                    // 触发来源与门槛/保留尾预算(台账据此回答「为什么压」)
                    "trigger": trigger.as_str(),
                    "threshold": threshold,
                    "retain": retain,
                    "items": range.fold_len,
                    "through": range.through_seq,
                    "manual": threshold.is_none(),
                }),
                user_seq.map(|s| vec![s]).unwrap_or_default(),
            ),
            sink,
        )?;
        let manual = threshold.is_none();
        let started_ms = clock();

        // ── 折叠价值裁定(决策模型;端口缺席 = 直通)──
        // 时机:选段之后、摘要之前——选段前没有有界候选集,摘要后
        // checkpoint 已定型。生效(enforce)时前缀须**重派生**:裁定是
        // 策略④的 1:1 内容替换(条目一条不删、下标不动),故
        // `prefix_len`/`estimated_tokens` 与数组长度裁前裁后逐项相等
        // ——变的只是前缀里那几条的内容(锁:host 侧 enforce 用例断言
        // 摘要输入含占位符、日志原文仍在、派生面长度不变)。
        let mut advice = crate::value_judge::FoldAdvice::default();
        if let Some(judge) = judge {
            let policy = judge.policy();
            let candidates = liuma_compaction::select_value_candidates(
                events.iter(),
                &range,
                &liuma_session::events::pruned_seqs(events.iter()),
                policy.min_chars,
                policy.preview_chars,
            );
            if !candidates.is_empty() {
                // 相位 judge:判定请求没有字符流,进度条走不确定态
                Self::commit(
                    log,
                    Self::progress_event(clock, "judge", 0, started_ms, &range, manual),
                    sink,
                )?;
                match judge.judge(&candidates).await {
                    Ok(a) => advice = a,
                    // fail-open:裁定失败照常折叠(收据由裁定方自行落
                    // answered{ok:false});FoldOutcome 不受影响
                    Err(e) => {
                        warn!("[liuma-agent-loop] 折叠价值裁定失败,照常折叠:{e}");
                    }
                }
            }
        }
        // 生效:裁定方已落 decision/pruned,日志是唯一权威(本地 events
        // 快照早于裁定落档),重派生后再切前缀
        let visible = if advice.applied {
            let l = log.lock().unwrap_or_else(|p| p.into_inner());
            derive_visible_messages(l.iter().collect::<Vec<_>>().iter())
        } else {
            visible
        };
        let Some(arr) = visible.as_array() else {
            return Ok(FoldOutcome::Skipped);
        };
        // 前缀 = 派生面头部到切点(含上次 checkpoint 占位;prefix_len
        // 已把该偏移算入——切 fold_len 会漏掉 through_seq 指向的尾条)
        let fold_messages = Value::Array(arr[..range.prefix_len].to_vec());
        // 进度相位(真实边界;UI 进度条的唯一数据源):
        // summarize(本条即开始信号,自动路径此前对桌面完全不可见)
        // → commit(摘要已返回,进入落档)→ done / failed(终局契约:
        // 每条退出路径必发,否则自动路径的静默失败会让 UI 悬死)
        Self::commit(
            log,
            Self::progress_event(clock, "summarize", 0, started_ms, &range, manual),
            sink,
        )?;
        // observed = 最新真实值(终局相位带上它);emitted = 上次落档值
        // (节流基准)——两者分开,收尾事件不因节流而丢最终字符数
        let mut observed_chars = 0usize;
        let mut emitted_chars = 0usize;
        let mut last_emit_ms = started_ms;
        let mut progress = |chars: usize| {
            observed_chars = chars;
            // 节流:字符增量 ≥ max(64, 2%) 或距上次 ≥ 200ms 才落一条
            // (逐 token 落档会灌爆日志与 durability sink)
            let step = 64.max(emitted_chars / 50);
            let now = clock();
            if chars < emitted_chars + step && now - last_emit_ms < PROGRESS_MIN_INTERVAL_MS {
                return;
            }
            emitted_chars = chars;
            last_emit_ms = now;
            if let Err(e) = Self::commit(
                log,
                Self::progress_event(clock, "summarize", chars, started_ms, &range, manual),
                sink,
            ) {
                // 回调不能上抛:后续落档失败会走 ? 传播,此处留痕即可
                error!("[liuma-agent-loop] 压缩进度落档失败: {e}");
            }
        };
        let summary = match transport
            .summarize_stream(header, &fold_messages, &mut progress)
            .await
        {
            Ok(s) => s,
            Err(e) => {
                // 终局 failed 先落(自动路径失败是静默 Skipped,不落
                // compaction/summary|error——UI 靠这条清位)
                if let Err(ce) = Self::commit(
                    log,
                    Self::progress_event(
                        clock,
                        "failed",
                        observed_chars,
                        started_ms,
                        &range,
                        manual,
                    ),
                    sink,
                ) {
                    error!("[liuma-agent-loop] 压缩终局落档失败: {ce}");
                }
                // 自动折叠失败(超时/拒绝):跳过折叠,历史保持完整,本次
                // turn 不受阻(不落 compaction/summary → 后续可见面与日志
                // 一致,不变式保持);手动失败上抛给调用方处置
                if threshold.is_some() {
                    error!("[liuma-agent-loop] 历史折叠失败,跳过: {e}");
                    return Ok(FoldOutcome::Skipped);
                }
                return Err(LoopError::Log(format!("压缩失败:{e}")));
            }
        };
        Self::commit(
            log,
            Self::progress_event(clock, "commit", observed_chars, started_ms, &range, manual),
            sink,
        )?;
        let seq = Self::commit(
            log,
            EventEnvelope::new(
                "compaction/summary",
                clock(),
                serde_json::json!({
                    "summary": summary,
                    "throughSeq": range.through_seq,
                    // 折叠遮蔽的可见面 seq 区间(投影据此判定
                    // retained 失效——端取 through_seq,启取折叠前缀首条 message seq,
                    // 退化时以 end 兜底)
                    "shadowedRange": {
                        "start": if range.shadowed_start == 0 { range.through_seq } else { range.shadowed_start },
                        "end": range.through_seq,
                    },
                    // 压缩统计(UI 标记行「已压缩 N 条(约 X tokens)」)
                    "items": range.fold_len,
                    "shadowedTokens": range.estimated_tokens,
                    // 价值裁定(决策模型)计数:分母诚实(评估 M / 共 N),
                    // 条数分「已生效」(prunedItems)与「若生效会裁多少」
                    // (noValueCandidates;仅记录档两者不同)
                    "prunedItems": if advice.applied { advice.no_value } else { 0 },
                    "prunedTokens": if advice.applied {
                        advice.no_value_chars as u64 / liuma_compaction::CHARS_PER_TOKEN
                    } else {
                        0
                    },
                    "noValueCandidates": advice.no_value,
                    "judgedCandidates": advice.judged,
                    "totalCandidates": advice.total,
                }),
            ),
            sink,
        )?;
        // 终局 done:落档完成(UI 据此补满进度条并沉降为标记行)
        Self::commit(
            log,
            Self::progress_event(clock, "done", observed_chars, started_ms, &range, manual),
            sink,
        )?;
        // 压缩后上下文占用估算(字符÷4):摘要请求不经 stats 审计
        // (summarize 不落 request-done),stats.context_used 若只采样
        // 正常请求 input,压缩后会停留旧值直到下一 turn——圆环/详情卡
        // 长时间显示压缩前占用(真机反馈「压缩后上下文没变」)。此处
        // 以压缩后派生面字符量估算,落载荷供 stats fold 重置。
        let remaining_tokens = {
            let l = log.lock().unwrap_or_else(|p| p.into_inner());
            derive_visible_messages(l.iter().collect::<Vec<_>>().iter())
                .to_string()
                .chars()
                .count() as u64
                / liuma_compaction::CHARS_PER_TOKEN
        };
        Self::commit(
            log,
            EventEnvelope::new_ignorable(
                "compaction/stats",
                clock(),
                serde_json::json!({ "contextUsed": remaining_tokens }),
            ),
            sink,
        )?;
        Ok(FoldOutcome::Folded {
            seq,
            items: range.fold_len as u64,
            tokens: range.estimated_tokens,
        })
    }

    /// 软取消收尾:turn/end 记录 cancelled 归因,phase 置 Stopped
    fn stop_cancelled(
        log: &Mutex<EventLog>,
        clock: &dyn Fn() -> i64,
        sink: &mut dyn FnMut(&EventEnvelope),
    ) -> Result<TurnOutcome, LoopError> {
        Self::commit(
            log,
            EventEnvelope::new(
                "turn/end",
                clock(),
                serde_json::json!({ "cancelled": "token" }),
            ),
            sink,
        )?;
        Err(LoopError::Cancelled)
    }

    /// 取消(cause 记录进日志;仅 turn 进行中生效)
    pub fn cancel(
        &mut self,
        cause: &str,
        clock: &(dyn Fn() -> i64 + Send + Sync),
        sink: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<(), LoopError> {
        if self.phase != Phase::Running {
            return Ok(());
        }
        Self::commit(
            &self.log,
            EventEnvelope::new(
                "turn/end",
                clock(),
                serde_json::json!({ "cancelled": cause }),
            ),
            sink,
        )?;
        self.phase = Phase::Stopped;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{ToolCallRequest, ToolOutput};
    use crate::transport::LlmEvent;
    use std::pin::Pin;
    use std::sync::Arc;

    /// 恒错 transport(模拟传输悬挂/失败被超时打断)
    struct FailingTransport;

    impl LlmTransport for FailingTransport {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            Err(TransportError::Other("transport stalled".into()))
        }
    }

    impl crate::summarizer::Summarizer for FailingTransport {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Err("no summarize".into()) })
        }
    }

    /// 极简成功 transport:一条内容后 Done(空响应已是可重试失败,
    /// 成功用例必须携带内容)
    struct EmptyTransport;

    impl LlmTransport for EmptyTransport {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            Ok(vec![LlmEvent::Chunk("ok".into()), LlmEvent::Done])
        }
    }

    impl crate::summarizer::Summarizer for EmptyTransport {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    struct NoTools;

    impl crate::tools::ToolPort for NoTools {
        async fn execute(&mut self, _call: &ToolCallRequest) -> ToolOutput {
            ToolOutput {
                output: String::new(),
                success: true,
                ..Default::default()
            }
        }
    }

    fn header() -> RequestHeader {
        RequestHeader {
            model: "test-model".into(),
            system: String::new(),
            temperature: 0.0,
            reasoning_effort: None,
            tools: Vec::new(),
        }
    }

    /// 记录 prompt-submit 收到的 turn 序号(其余三调用点直通)
    struct TurnNoRecorder {
        turns: Mutex<Vec<u64>>,
    }

    impl crate::hooks::HookPort for TurnNoRecorder {
        async fn on_prompt_submit(&self, _prompt: &str, turn: u64) -> crate::hooks::PreStepVerdict {
            self.turns.lock().unwrap().push(turn);
            crate::hooks::PreStepVerdict::Proceed
        }
        async fn pre_tool(
            &self,
            _call: &ToolCallRequest,
            _turn: u64,
        ) -> crate::hooks::PreToolVerdict {
            crate::hooks::PreToolVerdict::Proceed
        }
        async fn post_tool(
            &self,
            _call: &ToolCallRequest,
            _output: &ToolOutput,
            _turn: u64,
        ) -> crate::hooks::PostToolVerdict {
            crate::hooks::PostToolVerdict::Pass
        }
        async fn on_stop(&self, _turn: u64) -> crate::hooks::StopVerdict {
            crate::hooks::StopVerdict::Pass
        }
    }

    /// 回归锁(turn 计数维护字段):预置 K 条历史 turn/start 的日志上,
    /// prompt-submit 钩子收到 K+1、下一轮 K+2——维护字段与「全日志
    /// 计数」等价(原实现每轮全日志 filter().count(),O(n) 扫)
    #[tokio::test]
    async fn hook_turn_no_counts_seeded_turns() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        for _ in 0..3 {
            log.lock()
                .unwrap()
                .append(EventEnvelope::new("turn/start", 0, serde_json::json!({})))
                .unwrap();
        }
        let recorder = Arc::new(TurnNoRecorder {
            turns: Mutex::new(Vec::new()),
        });
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_hook_port(recorder.clone());
        let mut transport = EmptyTransport;
        let mut tools = NoTools;
        let clock = || 1i64;
        for _ in 0..2 {
            engine
                .run_turn(
                    TurnInputs::new("hi"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert_eq!(
            *recorder.turns.lock().unwrap(),
            vec![4, 5],
            "基线 3 条 turn/start 上两轮应收到 4、5(维护字段与全日志计数等价)"
        );
    }

    /// 把一把标准库互斥锁置为中毒(另起线程持锁 panic)。中毒即静默:
    /// 这里的 panic 是手段不是失败,不往测试输出里刷噪音。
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

    /// 回归锁(锁恢复式,AGENTS.md §1):日志锁中毒后引擎照常跑完整
    /// 回合——提交、每步 header 重建、runtime-context 注入与观察都不再
    /// 以「锁中毒」退场或静默跳过。中毒只说明持锁线程曾 panic;EventLog
    /// 纯内存且 append 自带 seq 连续性守卫,取回原值继续即可。
    #[tokio::test]
    async fn poisoned_log_turn_still_commits_and_injects() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        poison(&log);
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        // header 重建与 runtime-context 注入读的是同一把锁
        engine.set_header_rebuilder(Box::new(|_l| RequestHeader {
            model: "rebuilt".into(),
            ..header()
        }));
        engine.set_context_provider(Box::new(|| {
            Some(("policy snapshot".to_string(), Vec::new()))
        }));
        let mut transport = EmptyTransport;
        let mut tools = NoTools;
        let clock = || 1i64;
        let out = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await
            .expect("日志锁中毒不得让回合失败");
        assert_eq!(
            engine.header.model, "rebuilt",
            "header 重建不得因中毒被跳过"
        );
        assert_eq!(
            engine.projection.retained_text(),
            Some("policy snapshot"),
            "注入事件的观察不得因中毒被跳过"
        );
        // 事件照常落档且 seq 连续;turn/end 是末条
        let seqs: Vec<u64> = log
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|ev| ev.seq)
            .collect();
        assert!(!seqs.is_empty());
        assert!(
            seqs.windows(2).all(|w| w[1] == w[0] + 1),
            "seq 应连续:{seqs:?}"
        );
        assert_eq!(out.seq_range.1, *seqs.last().unwrap());
    }

    /// 回归锁(锁恢复式):重开会话的投影恢复不因日志锁中毒被静默
    /// 跳过(此前 if let Ok 在中毒时直接不恢复,runtime-context 的去重
    /// 基线丢失且无任何痕迹)。
    #[tokio::test]
    async fn poisoned_log_restore_projection_still_restores() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        // 干净日志上先注入一次 runtime-context 快照(留下 owned user/message)
        let mut first = LoopEngine::new(header(), Arc::clone(&log));
        first.set_context_provider(Box::new(|| {
            Some(("policy snapshot".to_string(), Vec::new()))
        }));
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            let clock = || 1i64;
            first
                .run_turn(
                    TurnInputs::new("hi"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert_eq!(first.projection.retained_text(), Some("policy snapshot"));
        poison(&log);
        // 重开会话:新引擎从同一份日志恢复投影
        let mut reopened = LoopEngine::new(header(), Arc::clone(&log));
        assert_eq!(reopened.projection.retained_text(), None);
        reopened.restore_projection();
        assert_eq!(
            reopened.projection.retained_text(),
            Some("policy snapshot"),
            "锁中毒不得跳过投影恢复"
        );
    }

    /// 回归锁(锁恢复式):路由基线读取不因日志锁中毒被当成「无基线」
    ///(此前 .ok()? 让中毒后的换路由通告被静默漏发)。
    #[tokio::test]
    async fn poisoned_log_route_baseline_still_read() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_turn_route(Some(serde_json::json!({ "provider": "p", "model": "a" })));
        let clock = || 1i64;
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("hi"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        poison(&log);
        engine.set_turn_route(Some(serde_json::json!({ "provider": "p", "model": "b" })));
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("again"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .expect("日志锁中毒不得让回合失败");
        }
        let notices = log
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .collect_of_types(&["user/message"])
            .into_iter()
            .filter(|ev| ev.data["source"]["kind"].as_str() == Some("model-selection"))
            .count();
        assert_eq!(notices, 1, "中毒后换路由仍须注入一次通告");
    }

    /// 回归锁(锁恢复式):steer 缓冲锁中毒时中途输入仍被认领(此前整
    /// 回合以「steer 缓冲锁中毒」中止,缓冲里的输入留在原地无人消费)。
    #[tokio::test]
    async fn poisoned_steer_buf_is_still_claimed() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let steer = Arc::new(Mutex::new(VecDeque::new()));
        steer.lock().unwrap().push_back(SteerInput {
            id: "steer-1".into(),
            text: "steer me".into(),
            images: Vec::new(),
            files: Vec::new(),
            source: None,
        });
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_steer_buf(Arc::clone(&steer));
        poison(&steer);
        let mut transport = EmptyTransport;
        let mut tools = NoTools;
        let clock = || 1i64;
        engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await
            .expect("steer 缓冲锁中毒不得让回合失败");
        assert!(
            steer.lock().unwrap_or_else(|p| p.into_inner()).is_empty(),
            "中途输入应被认领"
        );
        let claimed = log
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .collect_of_types(&["user/message"])
            .into_iter()
            .any(|ev| ev.data["id"].as_str() == Some("steer-1"));
        assert!(claimed, "认领的 steer 应落档为 user/message");
    }

    /// 路由事实层 + [model changed] 通告:turn/start 随生效路由落档;
    /// 路由变化在下一回合注入一次 model-selection 通告(随日志回放);
    /// 同路由续回合不注入;首轮(基线缺席)不注入
    #[tokio::test]
    async fn turn_route_fact_and_model_changed_notice() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_turn_route(Some(serde_json::json!({
            "provider": "deepseek", "model": "deepseek-flash",
        })));
        let clock = || 1i64;

        // 回合 1:turn/start 带路由;基线缺席 = initial,无通告
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("hi"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        let notices = || {
            log.lock()
                .unwrap()
                .collect_of_types(&["user/message"])
                .into_iter()
                .filter(|ev| ev.data["source"]["kind"].as_str() == Some("model-selection"))
                .count()
        };
        let start_route = || {
            log.lock()
                .unwrap()
                .last_of("turn/start")
                .and_then(|ev| ev.data.get("route").cloned())
        };
        assert_eq!(
            start_route(),
            Some(serde_json::json!({ "provider": "deepseek", "model": "deepseek-flash" })),
            "turn/start 应随生效路由落档"
        );
        assert_eq!(notices(), 0, "首轮无基线,不注入通告");

        // 回合 2:路由切换 → 注入一次通告(from/to 标签按 route_label)
        engine.set_turn_route(Some(serde_json::json!({
            "provider": "glm", "model": "glm-5.3-flashx",
        })));
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("again"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert_eq!(
            start_route(),
            Some(serde_json::json!({ "provider": "glm", "model": "glm-5.3-flashx" })),
        );
        assert_eq!(notices(), 1, "路由变化恰好注入一次");
        {
            let l = log.lock().unwrap();
            let notice = l
                .collect_of_types(&["user/message"])
                .into_iter()
                .find(|ev| ev.data["source"]["kind"].as_str() == Some("model-selection"))
                .unwrap();
            let text = notice.data["content"][0]["text"].as_str().unwrap();
            assert!(
                text.contains("generated by deepseek/deepseek-flash")
                    && text.contains("continues with glm/glm-5.3-flashx"),
                "routeLabel:跨 provider 显 provider/model,实际:{text}"
            );
        }

        // 回合 3:同路由续回合 → 不再注入
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("more"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert_eq!(notices(), 1, "同路由不重复注入");
        assert_eq!(
            start_route(),
            Some(serde_json::json!({ "provider": "glm", "model": "glm-5.3-flashx" })),
            "同路由 turn/start 照常落事实层"
        );
    }

    /// 模式切换旁白:上个回合之后切到 plan → 恰好一条 plan-mode 旁白
    /// (逐字文案);同态续回合不重复;切回 default 再来一条反向文案;
    /// 首回合(基线缺席)不注入
    #[tokio::test]
    async fn mode_switch_narrates_once_at_next_turn() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let clock = || 1i64;
        let mode_notices = || -> Vec<(Option<String>, Option<String>)> {
            log.lock()
                .unwrap()
                .collect_of_types(&["user/message"])
                .into_iter()
                .filter(|ev| ev.data["source"]["kind"].as_str() == Some("plan-mode"))
                .map(|ev| {
                    (
                        ev.data["content"][0]["text"].as_str().map(String::from),
                        ev.data["source"]["form"].as_str().map(String::from),
                    )
                })
                .collect()
        };
        let set_mode = |mode: &str| {
            log.lock()
                .unwrap()
                .append(EventEnvelope::new(
                    "session/mode",
                    0,
                    serde_json::json!({ "mode": mode }),
                ))
                .unwrap();
        };

        // 回合 1:模式先于首回合落档(plan)→ 基线缺席,不旁白
        set_mode("plan");
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("go"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert!(mode_notices().is_empty(), "首回合无基线,不旁白");

        // 回合 2:回合间隙切回 standard → 恰好一条反向旁白
        set_mode("standard");
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("go"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert_eq!(mode_notices().len(), 1, "切换恰好旁白一次");
        assert_eq!(
            mode_notices()[0],
            (
                Some("The user switched this session back to the default mode.".into()),
                Some("notice".into())
            ),
            "文案逐字"
        );

        // 回合 3:再切到 plan → 一条正向旁白(累计两条)
        set_mode("plan");
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("go"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert_eq!(mode_notices().len(), 2);
        assert_eq!(
            mode_notices()[1].0.as_deref(),
            Some("The user switched this session to plan mode."),
        );

        // 回合 4:同态续回合 → 不再旁白
        {
            let mut transport = EmptyTransport;
            let mut tools = NoTools;
            engine
                .run_turn(
                    TurnInputs::new("go"),
                    &mut transport,
                    &mut tools,
                    &clock,
                    &mut |_| {},
                )
                .await
                .unwrap();
        }
        assert_eq!(mode_notices().len(), 2, "同态不重复旁白");
    }

    /// 传输错误退场:turn/error 落档 + phase 复位(否则后续 turn
    /// 永久 Busy、日志悬着未闭合的 step/start)
    #[tokio::test]
    async fn transport_error_records_turn_error_and_recovers() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let mut transport = FailingTransport;
        let mut tools = NoTools;
        let clock = || 1i64;

        let r = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        assert!(matches!(r, Err(LoopError::Transport(_))));

        // 错误已持久化为 durable 事件
        {
            let l = log.lock().unwrap();
            let ty_err = l
                .iter()
                .find(|ev| ev.r#type == "turn/error")
                .expect("turn/error 应已落档");
            assert!(ty_err.data["error"].as_str().unwrap().contains("stalled"));
        }

        // phase 复位:换成功 transport 再来一轮,不再 Busy
        let mut ok_transport = EmptyTransport;
        let r2 = engine
            .run_turn(
                TurnInputs::new("again"),
                &mut ok_transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        assert!(r2.is_ok(), "错误退场后应可再次驱动 turn: {r2:?}");
        let l = log.lock().unwrap();
        assert!(l.iter().any(|ev| ev.r#type == "turn/end"));
    }

    /// 审计快照去重:信封变更时 audit request 携带 systemPrompt/tools
    /// 全量,未变更时省略(防每请求重复膨胀;headerEquals 语义)
    #[tokio::test]
    async fn audit_request_carries_snapshot_only_on_change() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let mut transport = EmptyTransport;
        let mut tools = NoTools;
        let clock = || 1i64;

        engine
            .run_turn(
                TurnInputs::new("one"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await
            .unwrap();
        engine
            .run_turn(
                TurnInputs::new("two"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await
            .unwrap();

        let audits = |log: &Arc<Mutex<EventLog>>| {
            log.lock()
                .unwrap()
                .iter()
                .filter(|ev| {
                    ev.r#type == "audit/call"
                        && ev.data["boundary"] == "llm"
                        && ev.data["operation"] == "request"
                })
                .map(|ev| ev.data["detail"].clone())
                .collect::<Vec<_>>()
        };
        let two = audits(&log);
        assert_eq!(two.len(), 2, "两 turn 两条 request 审计");
        assert!(
            two[0]["systemPrompt"].is_string(),
            "首请求携带全量快照: {}",
            two[0]
        );
        assert!(
            two[1]["systemPrompt"].is_null() && two[1]["tools"].is_null(),
            "信封未变 → 省略快照: {}",
            two[1]
        );
        assert!(two[1]["systemChars"].is_u64(), "字符数恒在场");

        // header 变更(set_header)→ 再次携带
        let mut h2 = header();
        h2.system = "changed-prompt".into();
        engine.set_header(h2);
        engine
            .run_turn(
                TurnInputs::new("three"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await
            .unwrap();
        let three = audits(&log);
        assert_eq!(three.len(), 3);
        assert_eq!(three[2]["systemPrompt"].as_str(), Some("changed-prompt"));
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::*;
    use crate::cancel::CancelToken;
    use crate::tools::{ToolCallRequest, ToolOutput};
    use crate::transport::LlmEvent;
    use std::pin::Pin;
    use std::sync::Arc;

    /// 回归锁:引擎可跨线程共享。分段的辅助方法持 `&self` 跨 await,
    /// `run_turn` 的 future 要能 spawn 就要求 `LoopEngine: Sync`——
    /// 任一回调端口退回只 `Send`(此前 StepHeaderRebuilder 如此),
    /// 宿主 serve 循环里的 tokio::spawn 即编译失败
    #[test]
    fn engine_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<LoopEngine>();
    }

    /// 脚本化 transport(整批,默认 stream_events 转发;顺序保持)。
    /// 外层 Vec = 多批(每次 stream 调用弹出一批;工具步的回合需要
    /// 「工具调用批 + 收尾批」两批);批耗尽后返回带内容的收尾批——
    /// 空响应已是可重试失败,不能再用空脚本收尾
    struct ScriptedTransport(Vec<Vec<LlmEvent>>);

    impl LlmTransport for ScriptedTransport {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            Ok(if self.0.is_empty() {
                vec![LlmEvent::Chunk("done".into()), LlmEvent::Done]
            } else {
                self.0.remove(0)
            })
        }
    }

    impl crate::summarizer::Summarizer for ScriptedTransport {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    /// 慢流 transport:100 条推理增量,每 30ms 一条(3s 总长)
    struct SlowReasoningStream;

    impl LlmTransport for SlowReasoningStream {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            Err(TransportError::Other("测试不走批量路径".into()))
        }

        async fn stream_events(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
            tx: tokio::sync::mpsc::UnboundedSender<LlmEvent>,
        ) -> Result<(), TransportError> {
            for i in 0..100 {
                if tx.send(LlmEvent::Reasoning(format!("段{i}"))).is_err() {
                    break; // 消费侧已断开(取消丢弃 future 的正常路径)
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
            Ok(())
        }
    }

    impl crate::summarizer::Summarizer for SlowReasoningStream {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    /// 静默流 transport:发出首帧后长时间无事件(模拟 provider/网络停顿,
    /// 「卡住了?」出现的那一刻——没有 chunk 在路上)。
    struct StallingStream;

    impl LlmTransport for StallingStream {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            Err(TransportError::Other("测试不走批量路径".into()))
        }

        async fn stream_events(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
            tx: tokio::sync::mpsc::UnboundedSender<LlmEvent>,
        ) -> Result<(), TransportError> {
            // 发一个 reasoning 帧(进入流态),随后无限期沉默
            let _ = tx.send(LlmEvent::Reasoning("开始".into()));
            std::future::pending::<()>().await;
            Ok(())
        }
    }

    impl crate::summarizer::Summarizer for StallingStream {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    struct NoTools;

    impl crate::tools::ToolPort for NoTools {
        async fn execute(&mut self, _call: &ToolCallRequest) -> ToolOutput {
            ToolOutput {
                output: String::new(),
                success: true,
                ..Default::default()
            }
        }
    }

    fn header() -> RequestHeader {
        RequestHeader {
            model: "test-model".into(),
            system: String::new(),
            temperature: 0.0,
            reasoning_effort: None,
            tools: Vec::new(),
        }
    }

    /// 推理增量逐条落档:Think 随流生长(此前攒到首个内容帧才
    /// 一次性 flush,推理期 UI 全空 =「Think 等输出完才显示」)
    #[tokio::test]
    async fn reasoning_deltas_commit_incrementally() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let mut transport = ScriptedTransport(vec![vec![
            LlmEvent::Reasoning("思".into()),
            LlmEvent::Reasoning("考".into()),
            LlmEvent::Chunk("答".into()),
            LlmEvent::AssistantMessage(serde_json::json!({ "content": "答" })),
            LlmEvent::Done,
        ]]);
        let mut seen: Vec<String> = Vec::new();
        let clock = || 1i64;
        {
            let mut sink = |ev: &EventEnvelope| seen.push(ev.r#type.clone());
            engine
                .run_turn(
                    TurnInputs::new("q"),
                    &mut transport,
                    &mut NoTools,
                    &clock,
                    &mut sink,
                )
                .await
                .unwrap();
        }
        let reasoning_count = seen.iter().filter(|t| *t == "assistant/reasoning").count();
        assert!(reasoning_count >= 2, "推理应逐条落档: {seen:?}");
        let first_reasoning = seen
            .iter()
            .position(|t| t == "assistant/reasoning")
            .unwrap();
        let first_chunk = seen
            .iter()
            .position(|t| t == "assistant/chunk")
            .expect("chunk");
        assert!(first_reasoning < first_chunk, "推理先于内容: {seen:?}");
        let l = log.lock().unwrap();
        let texts: Vec<String> = l
            .iter()
            .filter(|ev| ev.r#type == "assistant/reasoning")
            .map(|ev| ev.data["text"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(texts, vec!["思", "考"], "增量原样(不合并): {texts:?}");
    }

    /// usage 合并:null 毒化帧不再顶掉真实用量,transport 附带的 ttft
    /// 并入同一对象(request-done 携带完整用量;统计条输入/输出/首 token 的数据源)
    #[tokio::test]
    async fn usage_merge_survives_null_poison_frame() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let mut transport = ScriptedTransport(vec![vec![
            LlmEvent::Usage(Value::Null),
            LlmEvent::Chunk("答".into()),
            LlmEvent::AssistantMessage(serde_json::json!({ "content": "答" })),
            LlmEvent::Usage(serde_json::json!({ "input_tokens": 10, "output_tokens": 5 })),
            LlmEvent::Usage(serde_json::json!({ "ttftMs": 120 })),
            LlmEvent::Done,
        ]]);
        let clock = || 1i64;
        {
            let mut sink = |_: &EventEnvelope| {};
            engine
                .run_turn(
                    TurnInputs::new("q"),
                    &mut transport,
                    &mut NoTools,
                    &clock,
                    &mut sink,
                )
                .await
                .unwrap();
        }
        let l = log.lock().unwrap();
        let done = l
            .iter()
            .find(|ev| ev.r#type == "audit/call" && ev.data["operation"] == "request-done")
            .expect("request-done 落档");
        assert_eq!(
            done.data["detail"]["usage"],
            serde_json::json!({ "input_tokens": 10, "output_tokens": 5, "ttftMs": 120 }),
            "null 帧让位,真实用量与 ttft 合并"
        );
    }

    /// 渲染意图双事件落档:call 侧(present_call)与 result 侧
    /// (ToolOutput.view)各自在场;无视图工具零噪音
    #[tokio::test]
    async fn tool_view_persists_on_call_and_result_events() {
        use crate::presentation::{FileDiff, ToolView};

        struct DiffTool;
        impl crate::tools::ToolPort for DiffTool {
            fn specs(&self) -> Vec<Value> {
                serde_json::json!([{ "type": "function",
                    "function": { "name": "file_edit", "parameters": {} } }])
                .as_array()
                .cloned()
                .unwrap_or_default()
            }
            async fn execute(&mut self, _call: &ToolCallRequest) -> ToolOutput {
                ToolOutput {
                    output: "edited a.txt (1 replacement)".into(),
                    success: true,
                    view: Some(ToolView::Diff {
                        diffs: vec![FileDiff {
                            path: "a.txt".into(),
                            old_text: Some("old".into()),
                            new_text: "new".into(),
                        }],
                    }),
                    ..Default::default()
                }
            }
            fn present_call(&self, _call: &ToolCallRequest) -> Option<ToolView> {
                Some(ToolView::Diff {
                    diffs: vec![FileDiff {
                        path: "a.txt".into(),
                        old_text: Some("old".into()),
                        new_text: "new".into(),
                    }],
                })
            }
        }

        struct PlainTool;
        impl crate::tools::ToolPort for PlainTool {
            fn specs(&self) -> Vec<Value> {
                serde_json::json!([{ "type": "function",
                    "function": { "name": "plain", "parameters": {} } }])
                .as_array()
                .cloned()
                .unwrap_or_default()
            }
            async fn execute(&mut self, _call: &ToolCallRequest) -> ToolOutput {
                ToolOutput {
                    output: "ok".into(),
                    success: true,
                    ..Default::default()
                }
            }
        }

        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let mut transport = ScriptedTransport(vec![
            vec![
                LlmEvent::AssistantMessage(serde_json::json!({
                    "content": "",
                    "tool_calls": [ { "id": "c1", "name": "file_edit",
                        "arguments": { "path": "a.txt", "old_text": "old", "new_text": "new" } } ],
                })),
                LlmEvent::Done,
            ],
            vec![LlmEvent::Chunk("edited".into()), LlmEvent::Done],
        ]);
        let mut plain_transport = ScriptedTransport(vec![
            vec![
                LlmEvent::AssistantMessage(serde_json::json!({
                    "content": "",
                    "tool_calls": [ { "id": "c2", "name": "plain", "arguments": {} } ],
                })),
                LlmEvent::Done,
            ],
            vec![LlmEvent::Chunk("done".into()), LlmEvent::Done],
        ]);
        let clock = || 1i64;
        engine
            .run_turn(
                TurnInputs::new("edit"),
                &mut transport,
                &mut DiffTool,
                &clock,
                &mut |_| {},
            )
            .await
            .unwrap();
        engine
            .run_turn(
                TurnInputs::new("plain"),
                &mut plain_transport,
                &mut PlainTool,
                &clock,
                &mut |_| {},
            )
            .await
            .unwrap();

        let l = log.lock().unwrap();
        let call = l.iter().find(|e| e.r#type == "tool/call").unwrap();
        assert_eq!(call.data["view"]["card"], "diff", "call 侧视图在场");
        assert_eq!(call.data["view"]["diffs"][0]["path"], "a.txt");
        let result = l.iter().find(|e| e.r#type == "tool/result").unwrap();
        assert_eq!(result.data["view"]["card"], "diff", "result 侧视图在场");

        // 无视图工具:两事件均无 view 键(零噪音)
        let plain_call = l.iter().filter(|e| e.r#type == "tool/call").nth(1).unwrap();
        assert!(plain_call.data.get("view").is_none());
        let plain_result = l
            .iter()
            .filter(|e| e.r#type == "tool/result")
            .nth(1)
            .unwrap();
        assert!(plain_result.data.get("view").is_none());
    }

    /// 流中取消:每个到达事件都是安全点——断流收尾要快(不等流完),
    /// turn/end(cancelled) 落档,phase 复位
    #[tokio::test]
    async fn cancel_mid_stream_stops_promptly() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let token = CancelToken::new();
        engine.set_cancel(token.clone());
        let mut transport = SlowReasoningStream;
        let mut tools = NoTools;
        let clock = || 1i64;

        let canceller = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            token.cancel();
        });
        let started = std::time::Instant::now();
        let r = engine
            .run_turn(
                TurnInputs::new("q"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        let elapsed = started.elapsed();
        canceller.await.unwrap();
        assert!(
            matches!(r, Err(LoopError::Cancelled)),
            "取消应温和返回: {r:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(1000),
            "断流应即时(实际 {elapsed:?};流总长 3s)"
        );
        let l = log.lock().unwrap();
        assert!(
            l.iter()
                .any(|ev| ev.r#type == "turn/end" && ev.data.get("cancelled").is_some())
        );
        assert_eq!(engine.phase(), Phase::Idle, "取消后相位复位");
        // 回归锁:同一次取消只收一次尾——内层取消臂与「出网返回后」安全点
        // 对同次取消各收一次 = 日志双 turn/end,桌面「已中断」行重复显示
        // (借用已持守卫计数;count_events 会再锁同一线程即自死锁)
        let ends = l.iter().filter(|ev| ev.r#type == "turn/end").count();
        assert_eq!(ends, 1, "取消收尾必须恰好一条 turn/end");
    }

    /// 流中**停顿**(无事件到达)时取消:provider/网络卡住、「卡住了?」
    /// 出现的瞬间没有 chunk 在路上——旧实现对取消只在 `rx.recv()` 事件臂
    /// 检查,无事件则 select 永久悬挂 → 引擎不返回 → driver 不推
    /// running:false → UI 动画不停。回归:取消须**不依赖下一个事件**仍中断。
    #[tokio::test]
    async fn cancel_during_stream_stall_interrupts_without_next_event() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        let token = CancelToken::new();
        engine.set_cancel(token.clone());
        let mut transport = StallingStream;
        let mut tools = NoTools;
        let clock = || 1i64;

        let canceller = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            token.cancel();
        });
        let started = std::time::Instant::now();
        let r = engine
            .run_turn(
                TurnInputs::new("q"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        let elapsed = started.elapsed();
        canceller.await.unwrap();
        assert!(
            matches!(r, Err(LoopError::Cancelled)),
            "停顿中取消应温和返回: {r:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(1000),
            "停顿断流应即时(实际 {elapsed:?};transport 永不返回)"
        );
        let l = log.lock().unwrap();
        assert!(
            l.iter()
                .any(|ev| ev.r#type == "turn/end" && ev.data.get("cancelled").is_some())
        );
        assert_eq!(engine.phase(), Phase::Idle, "取消后相位复位");
        // 同上:单次取消恰好一条 turn/end(经已持守卫计数,防自死锁)
        let ends = l.iter().filter(|ev| ev.r#type == "turn/end").count();
        assert_eq!(ends, 1, "取消收尾必须恰好一条 turn/end");
    }

    // ---- 失败自动重试(策略注入 1ms 级短延迟)----

    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    fn count_events(log: &Arc<Mutex<EventLog>>, ty: &str) -> usize {
        log.lock()
            .unwrap()
            .iter()
            .filter(|e| e.r#type == ty)
            .count()
    }

    fn count_audits(log: &Arc<Mutex<EventLog>>) -> usize {
        log.lock()
            .unwrap()
            .iter()
            .filter(|e| e.r#type == "audit/call" && e.data["boundary"] == "llm")
            .count()
    }

    fn fast_policy() -> RetryPolicy {
        RetryPolicy {
            initial_delay_ms: 1,
            ..RetryPolicy::default()
        }
    }

    /// 依序脚本化传输结果(Ok 事件批 / Err 分类错误);记录尝试次数
    struct RetryScriptTransport {
        script: Vec<Result<Vec<LlmEvent>, TransportError>>,
        attempts: AtomicUsize,
    }

    impl LlmTransport for RetryScriptTransport {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            self.attempts.fetch_add(1, AtomicOrdering::SeqCst);
            match self.script.is_empty() {
                true => Ok(vec![LlmEvent::Chunk("兜底".into()), LlmEvent::Done]),
                false => self.script.remove(0),
            }
        }
    }

    impl crate::summarizer::Summarizer for RetryScriptTransport {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    /// 逐事件流式传输:第 1 次尝试落「残段 chunk + reasoning」后断流,
    /// 第 2 次成功——验证 stream-reset 丢弃标记与残段不进最终消息
    struct MidStreamFailTransport {
        attempts: AtomicUsize,
    }

    impl LlmTransport for MidStreamFailTransport {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            Err(TransportError::Other("测试不走批量路径".into()))
        }

        async fn stream_events(
            &mut self,
            _header: &RequestHeader,
            _messages: &Value,
            tx: tokio::sync::mpsc::UnboundedSender<LlmEvent>,
        ) -> Result<(), TransportError> {
            let n = self.attempts.fetch_add(1, AtomicOrdering::SeqCst) + 1;
            if n == 1 {
                let _ = tx.send(LlmEvent::Chunk("残段".into()));
                let _ = tx.send(LlmEvent::Reasoning("想".into()));
                return Err(TransportError::Transport("断流".into()));
            }
            let _ = tx.send(LlmEvent::Chunk("ok".into()));
            let _ = tx.send(LlmEvent::Done);
            Ok(())
        }
    }

    impl crate::summarizer::Summarizer for MidStreamFailTransport {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    /// 上下文溢出 transport:首次尝试报 CONTEXT_OVERFLOW,其后成功;
    /// 记录每次请求面(断言第二次已折叠)
    struct OverflowRetryTransport {
        attempts: AtomicUsize,
        seen: Vec<Value>,
    }

    impl LlmTransport for OverflowRetryTransport {
        async fn stream(
            &mut self,
            _header: &RequestHeader,
            messages: &Value,
        ) -> Result<Vec<LlmEvent>, TransportError> {
            self.seen.push(messages.clone());
            let n = self.attempts.fetch_add(1, AtomicOrdering::SeqCst) + 1;
            if n == 1 {
                return Err(TransportError::ContextOverflow {
                    status: 400,
                    body: "maximum context length exceeded".into(),
                });
            }
            Ok(vec![
                LlmEvent::Chunk("ok".into()),
                LlmEvent::AssistantMessage(serde_json::json!({ "content": "ok" })),
                LlmEvent::Done,
            ])
        }
    }

    impl crate::summarizer::Summarizer for OverflowRetryTransport {
        fn summarize<'a>(
            &'a mut self,
            _header: &'a RequestHeader,
            _messages: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
            Box::pin(async { Ok("ckpt".into()) })
        }
    }

    /// 回归锁:上下文超长 → 强制压缩一次 → 重试同一请求(重试仅
    /// 一次)。断言:compaction/summary 落档、重试行带
    /// CONTEXT_OVERFLOW/reason=context-overflow/delayMs=0、第二请求面已
    /// 折叠(第一请求面未折叠)、总尝试 2 次(不盲目多次重发)。
    #[tokio::test]
    async fn context_overflow_compacts_then_retries_once() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        {
            let mut l = log.lock().unwrap();
            for i in 0..4 {
                l.append(EventEnvelope::new(
                    "user/message",
                    0,
                    serde_json::json!({ "content": format!("q{i}") }),
                ))
                .unwrap();
                l.append(EventEnvelope::new(
                    "assistant/message",
                    0,
                    serde_json::json!({ "content": format!("a{i}") }),
                ))
                .unwrap();
            }
        }
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        // 阈值不可达 → step 起点不自动折叠;保留尾 1 token → 溢出强制
        // 压缩必产出前缀(两条路径的差异被隔离)
        engine.set_fold_thresholds(u64::MAX, 1);
        let mut transport = OverflowRetryTransport {
            attempts: AtomicUsize::new(0),
            seen: Vec::new(),
        };
        let clock = || 1i64;
        let mut sink = |_: &EventEnvelope| {};
        engine
            .run_turn(
                TurnInputs::new("go"),
                &mut transport,
                &mut NoTools,
                &clock,
                &mut sink,
            )
            .await
            .unwrap();

        let (retry_code, retry_reason, retry_delay) = {
            let l = log.lock().unwrap();
            let retry = l
                .iter()
                .find(|e| e.r#type == "llm/retry")
                .expect("溢出重试行");
            (
                retry.data["code"].as_str().unwrap_or_default().to_string(),
                retry.data["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                retry.data["delayMs"].as_u64().unwrap_or(u64::MAX),
            )
        };
        assert_eq!(
            count_events(&log, "compaction/summary"),
            1,
            "溢出触发一次强制压缩"
        );
        // 压缩后占用估算信号:摘要请求不经 request-done 审计,无此信号
        // 则 stats.context_used 停留压缩前采样(圆环不回落)
        assert_eq!(
            count_events(&log, "compaction/stats"),
            1,
            "压缩后应落 compaction/stats 信号"
        );
        {
            let l = log.lock().unwrap();
            let s = l
                .iter()
                .find(|e| e.r#type == "compaction/stats")
                .expect("compaction/stats");
            let used = s.data["contextUsed"].as_u64().expect("contextUsed");
            assert!(used > 0, "估算应非零");
            assert!(
                used < 900_000,
                "压缩后估算应远小于压缩前全量(样本为短历史): {used}"
            );
        }
        assert_eq!(count_events(&log, "llm/retry-started"), 1);
        assert_eq!(retry_code, "CONTEXT_OVERFLOW");
        assert_eq!(retry_reason, "context-overflow");
        assert_eq!(retry_delay, 0, "压缩后即时重试(无退避)");
        assert_eq!(
            transport.attempts.load(AtomicOrdering::SeqCst),
            2,
            "溢出只重试一次"
        );
        assert!(
            !transport.seen[0]
                .to_string()
                .contains("<compacted-summary>"),
            "首请求面为全历史"
        );
        assert!(
            transport.seen[1]
                .to_string()
                .contains("<compacted-summary>"),
            "重试请求面已折叠"
        );
    }

    /// 瞬态失败后成功:重试事件成对(retry/retry-started),最终消息
    /// 只含成功尝试文本
    #[tokio::test]
    async fn retry_succeeds_after_transient_failures() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_retry_policy(fast_policy());
        let mut transport = RetryScriptTransport {
            script: vec![
                Err(TransportError::Transport("连接失败".into())),
                Err(TransportError::Server {
                    status: 502,
                    body: "bad gateway".into(),
                }),
                Ok(vec![LlmEvent::Chunk("答案".into()), LlmEvent::Done]),
            ],
            attempts: AtomicUsize::new(0),
        };
        let mut tools = NoTools;
        let clock = || 1i64;
        let outcome = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await
            .expect("瞬态失败后应成功");
        assert_eq!(outcome.assistant_message, "答案", "最终消息 = 成功尝试文本");
        assert_eq!(transport.attempts.load(AtomicOrdering::SeqCst), 3);
        assert_eq!(count_events(&log, "llm/retry"), 2, "两次失败各一条重试排定");
        assert_eq!(count_events(&log, "llm/retry-started"), 2, "退避结束各一条");
        assert_eq!(count_events(&log, "turn/error"), 0);
        // audit:每次尝试一对 request/request-done(3 次尝试)
        assert_eq!(count_audits(&log), 6, "三次尝试各一对审计");
    }

    /// 401 直通:零重试,turn/error 携带 AUTH 码
    #[tokio::test]
    async fn auth_failure_passes_through_without_retry() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_retry_policy(fast_policy());
        let mut transport = RetryScriptTransport {
            script: vec![Err(TransportError::Auth {
                status: 401,
                body: "nope".into(),
            })],
            attempts: AtomicUsize::new(0),
        };
        let mut tools = NoTools;
        let clock = || 1i64;
        let r = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        assert!(matches!(
            r,
            Err(LoopError::Transport(TransportError::Auth { .. }))
        ));
        assert_eq!(
            transport.attempts.load(AtomicOrdering::SeqCst),
            1,
            "401 不重试"
        );
        assert_eq!(count_events(&log, "llm/retry"), 0);
        let code = log
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.r#type == "turn/error")
            .expect("turn/error 落档")
            .data["code"]
            .clone();
        assert_eq!(code, "AUTH");
    }

    /// 空响应:可重试分类;耗尽后 turn/error 携带 EMPTY_RESPONSE
    /// (桌面层重试行与「回合出错」通告并存)
    #[tokio::test]
    async fn empty_response_retries_then_exhausts() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_retry_policy(RetryPolicy {
            max_retries: 2,
            initial_delay_ms: 1,
            ..RetryPolicy::default()
        });
        let mut transport = RetryScriptTransport {
            // 恒空流(Done 哨兵、零内容)
            script: vec![Ok(vec![LlmEvent::Done]); 8],
            attempts: AtomicUsize::new(0),
        };
        let mut tools = NoTools;
        let clock = || 1i64;
        let r = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        assert!(matches!(
            r,
            Err(LoopError::Transport(TransportError::EmptyResponse))
        ));
        // 首请求 + 2 重试 = 3 次尝试;耗尽不再第 4 次
        assert_eq!(transport.attempts.load(AtomicOrdering::SeqCst), 3);
        assert_eq!(count_events(&log, "llm/retry"), 2);
        assert_eq!(count_events(&log, "llm/retry-started"), 2);
        let code = log
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.r#type == "turn/error")
            .expect("turn/error 落档")
            .data["code"]
            .clone();
        assert_eq!(code, "EMPTY_RESPONSE");
    }

    /// 空物化消息同样按空响应处理:provider 只回思考、最终消息无文本
    /// 且无 tool_calls(推理烧尽输出预算的形态)→ 走重试而非落档;
    /// 空消息一旦入日志即成历史毒丸,重发被 provider 拒绝。重试成功
    /// 后落档的是有内容的消息,日志全程无空 assistant/message
    #[tokio::test]
    async fn empty_materialized_message_retries_without_poison() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_retry_policy(fast_policy());
        let mut transport = RetryScriptTransport {
            // 首尝试:空文本物化消息;次尝试:正常文本消息
            script: vec![
                Ok(vec![
                    LlmEvent::AssistantMessage(serde_json::json!({
                        "content": "", "tool_calls": []
                    })),
                    LlmEvent::Done,
                ]),
                Ok(vec![
                    LlmEvent::Chunk("正文".into()),
                    LlmEvent::AssistantMessage(serde_json::json!({ "content": "正文" })),
                    LlmEvent::Done,
                ]),
            ],
            attempts: AtomicUsize::new(0),
        };
        let mut tools = NoTools;
        let clock = || 1i64;
        let r = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        assert!(r.is_ok(), "重试应成功: {r:?}");
        assert_eq!(transport.attempts.load(AtomicOrdering::SeqCst), 2);
        assert_eq!(count_events(&log, "assistant/message"), 1, "只落成功消息");
        assert_eq!(count_events(&log, "llm/retry"), 1, "空物化消息按空响应重试");
        let locked = log.lock().unwrap();
        let persisted = locked
            .iter()
            .find(|e| e.r#type == "assistant/message")
            .expect("成功消息在场");
        assert_eq!(persisted.data["content"], "正文");
    }

    /// mid-stream 断流:已落档残段以 stream-reset 标记丢弃,最终
    /// assistant/message 只含成功尝试文本(记录优先的追加式丢弃)
    #[tokio::test]
    async fn mid_stream_failure_discards_partial_chunks() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_retry_policy(fast_policy());
        let mut transport = MidStreamFailTransport {
            attempts: AtomicUsize::new(0),
        };
        let mut tools = NoTools;
        let clock = || 1i64;
        let outcome = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await
            .expect("断流后重试应成功");
        assert_eq!(outcome.assistant_message, "ok", "残段不得混入最终消息");
        assert_eq!(count_events(&log, "assistant/stream-reset"), 1);
        assert_eq!(count_events(&log, "llm/retry"), 1);
    }

    /// 退避等待中取消:立即中止重试转 aborted,不再发下一次请求
    #[tokio::test]
    async fn cancel_during_backoff_aborts_without_next_request() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_retry_policy(RetryPolicy {
            initial_delay_ms: 5_000,
            ..RetryPolicy::default()
        });
        let token = CancelToken::new();
        engine.set_cancel(token.clone());
        let mut transport = RetryScriptTransport {
            script: vec![Err(TransportError::Transport("boom".into()))],
            attempts: AtomicUsize::new(0),
        };
        let mut tools = NoTools;
        let clock = || 1i64;
        // 首次失败进入 5s 退避;50ms 后取消触发
        {
            let token = token.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                token.cancel();
            });
        }
        let r = engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut transport,
                &mut tools,
                &clock,
                &mut |_| {},
            )
            .await;
        assert!(
            matches!(r, Err(LoopError::Cancelled)),
            "退避中取消 → aborted: {r:?}"
        );
        assert_eq!(
            transport.attempts.load(AtomicOrdering::SeqCst),
            1,
            "不再发请求"
        );
        assert_eq!(count_events(&log, "llm/retry"), 1, "重试已排定");
        assert_eq!(count_events(&log, "llm/retry-started"), 0, "退避未结束");
        let l = log.lock().unwrap();
        assert!(
            l.iter()
                .any(|ev| ev.r#type == "turn/end" && ev.data.get("cancelled").is_some())
        );
        // 经已持守卫计数(再锁同一线程即自死锁)
        let ends = l.iter().filter(|ev| ev.r#type == "turn/end").count();
        assert_eq!(ends, 1, "取消收尾必须恰好一条 turn/end");
    }

    /// 回归锁:workspace 指令 provider 产出的载荷自带 id 时,注入行照常落档。
    /// 此处 let 链把「缺 id 才补」写成了「缺 id 才提交」——带 id 的载荷被
    /// 静默丢弃(模型看不到那份指令)。skill 目录的同形注入写法正确,一并锁住
    #[tokio::test]
    async fn injected_payload_with_existing_id_is_committed() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let mut engine = LoopEngine::new(header(), Arc::clone(&log));
        engine.set_instructions_provider(Box::new(|_: &[String]| {
            Some(serde_json::json!({
                "id": "instr-fixed-id",
                "content": [{ "type": "text", "text": "workspace rules" }],
                "source": { "kind": "instructions" },
            }))
        }));
        engine.set_skill_catalog_provider(Box::new(|| {
            Some(serde_json::json!({
                "id": "catalog-fixed-id",
                "content": [{ "type": "text", "text": "skills" }],
                "source": { "kind": "skill-catalog" },
            }))
        }));
        let clock = || 1i64;
        let mut sink = |_: &EventEnvelope| {};
        engine
            .run_turn(
                TurnInputs::new("hi"),
                &mut ScriptedTransport(Vec::new()),
                &mut NoTools,
                &clock,
                &mut sink,
            )
            .await
            .unwrap();
        let events: Vec<EventEnvelope> = log.lock().unwrap().iter().collect();
        let ids: Vec<&str> = events
            .iter()
            .filter(|ev| ev.r#type == "user/message")
            .filter_map(|ev| ev.data["id"].as_str())
            .collect();
        assert!(
            ids.contains(&"instr-fixed-id"),
            "带 id 的 workspace 指令载荷应落档,实际 user/message id:{ids:?}"
        );
        assert!(
            ids.contains(&"catalog-fixed-id"),
            "带 id 的 skill 目录载荷应落档,实际 user/message id:{ids:?}"
        );
    }
}

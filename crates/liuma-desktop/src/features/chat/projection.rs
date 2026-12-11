//! 客方事件 → 节点流投影(纯函数;vendor `ui-conversation` ChatView 的
//! 简化版)。节点按稳定 key 增量更新(append/定稿/配对),顺序 = 事件序。
//!
//! 事件形状源 `liuma-core/src/translate.rs`(客方 camelCase);未列类型忽略。

use crate::kits::i18n::t;
use liuma_core::proto::SessionEvent;
use serde_json::Value;

/// 工具执行态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    /// 执行中
    Running,
    /// 成功
    Done,
    /// 失败
    Error,
    /// 被中断(回合中止时仍未落定;渲染层 amber 状态点,
    /// 不再残留运行扫光)
    Stopped,
}

/// todo 条目(todo/write 投影;渲染在 todo_dock)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItem {
    /// 内容
    pub content: String,
    /// completed / in_progress / pending
    pub status: String,
}

/// 通告行类别(渲染期词典化;locale-owned:宿主 detail 逐字直显)
#[derive(Debug, Clone, PartialEq)]
pub enum NoticeKind {
    /// 回合错误(detail = 宿主错误原文;缺席时渲染层兜底「未知错误」)
    TurnError { detail: Option<String> },
    /// 压缩失败(text = 宿主 settlement 原文直显)
    Compaction { text: String },
    /// 本地通告(shell 直推的操作反馈;构建期定稿文案,不随档重渲)
    Local { text: String },
}

/// 本回合交付单元(present 宣告 ∪ diff 写入的并集投影)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deliverable {
    /// 文件路径(模型面;渲染时按工作区根展开)
    pub path: String,
    /// 模型宣告的一句描述(交付层语义「是什么」);None = 副标题
    /// 依次回退变更统计 / 大写扩展名
    pub description: Option<String>,
    /// 变更层统计(最后一次编辑的 +added/-removed;变更层语义
    /// 「改了多少」,diff 派生与后随编辑更新,宣告不携带)
    pub stat: Option<(u64, u64)>,
    /// 是否经模型 present 宣告(渲染分层:宣告 = 60px 交付卡,
    /// 未宣告变更 = 26px 紧凑行)
    pub announced: bool,
}

/// 消息流节点(稳定 key;同 key 增量替换)
#[derive(Debug, Clone, PartialEq)]
pub enum ChatNode {
    /// 用户消息(user/message 与 agent/inbox/spliced 插入)
    User {
        /// 稳定 key(user:<seq> / user:<id>)
        key: String,
        /// 文本
        text: String,
        /// 图片块(attachment 引用数组;空 = 纯文本)
        images: Vec<Value>,
        /// 文件块(attachment 引用数组;空 = 无文件)
        files: Vec<Value>,
        /// 消息时刻(信封毫秒;操作行时间戳,0 = 缺席)
        time: i64,
    },
    /// 注入上下文(user/message + source.kind ≠ "user";4a 完整溯源模型):
    /// 模型实际收到的非用户来源消息(AGENTS.md / @session 快照),折叠渲染
    /// 为「注入行」。
    Context {
        /// 稳定 key(ctx:<seq>)
        key: String,
        /// 模型可见注入文本(content)
        content: String,
        /// 来源染色(source;kind/form + producer 扩展字段)
        source: Value,
    },
    /// 助手消息(流式增量 → assistant/message 定稿)
    Assistant {
        /// 稳定 key(a:<turn>:<step>)
        key: String,
        /// 正文
        text: String,
        /// 正文版本号(text 每次突变 +1;流式 drive 帧首 O(1) 判「未变」
        /// ——稳态帧原实现逐节点全文 memcmp,大会话每帧 O(全部正文字节))
        text_ver: u32,
        /// 思考内容(Think 折叠行,点击展开)
        reasoning: String,
        /// 流式进行中
        streaming: bool,
        /// 定稿用量(durationMs/ttftMs/outputTokens)
        usage: Option<Value>,
        /// 持久消息 id(assistant/message 落档;反馈定位 key)
        message_id: String,
    },
    /// 工具调用(tool/call → tool/result 配对)
    Tool {
        /// 稳定 key(call:<callId>)
        key: String,
        /// 工具名
        name: String,
        /// 折叠摘要(工具名感知键序;见 [`summarize_call`])
        summary: String,
        /// 执行态
        state: ToolState,
        /// 原始参数(JSON 字符串)
        arguments: String,
        /// 输出(配对 tool/result)
        output: Option<String>,
        /// 渲染意图(call 侧 = 运行中意图,result 侧 = 已应用事实;
        /// 无视图 = 通用 IN/OUT 卡。窄化在 ui/toolcard)
        view: Option<Value>,
        /// 结果图片(MCP 图片桥;image 引用块数组,缺席 = 无图)
        images: Vec<Value>,
    },
    /// 回合收尾(turn/end)
    TurnTail {
        /// 稳定 key(turn-end:<seq>)
        key: String,
        /// 中断(true)/正常完成
        aborted: bool,
        /// 轮号(turn_usage 桶的查询键;与 Translator 计数同源)
        turn: u64,
        /// 收尾时刻(轮尾时钟文本;信封毫秒)
        ended_ms: i64,
        /// 轮墙钟用时(turn/end − turn/start;0 = 起始未知)
        run_ms: i64,
        /// 本回合交付宣告(present;去重保序,后到覆盖 description)
        deliverables: Vec<Deliverable>,
    },
    /// 通告行(turn/error 等异常落档的可视化)
    Notice {
        /// 稳定 key
        key: String,
        /// 类别(渲染期词典化;宿主 detail 逐字)
        kind: NoticeKind,
    },
    /// 压缩标记行(compaction/summary 落档;单行统计 + 点击定位台账
    /// 记录——摘要全文的归宿是检查器,聊天流只留事实)
    Compaction {
        /// 稳定 key(cpt:<seq>;seq 即台账 compacted 记录的定位锚)
        key: String,
        /// 折叠条数(None = 载荷无统计,标题退「上下文已压缩」)
        items: Option<u64>,
        /// 折叠前缀估算 token
        tokens: Option<u64>,
        /// 价值裁定**已生效**裁掉的条数(0/缺席 = 未裁)
        pruned: Option<u64>,
    },
    /// 压缩空反馈行(compaction/error kind=empty;渲染期词典化,
    /// 中性别红。宿主载荷是英文常量,事件原文不动)
    CompactStatus {
        /// 稳定 key(cpt-empty:<seq>)
        key: String,
    },
    /// 计划归档卡(plan/submitted 落档;批准/取消仅更新状态)
    Plan {
        /// 稳定 key(plan:<seq>)
        key: String,
        /// 计划正文(markdown)
        plan: String,
        status: PlanStatus,
    },
    /// 模型请求重试行(llm/retry 落档;
    /// 状态随 llm/retry-started / 取消收尾演化)
    Retry {
        /// 稳定 key(retry:<seq>)
        key: String,
        /// 第几次重试(1 起)
        retry: u32,
        /// 重试上限
        max_retries: u32,
        /// 本次退避时长(毫秒;倒计时源)
        delay_ms: u64,
        /// 失败分类码(TRANSPORT/TIMEOUT/SERVER/RATE_LIMIT/EMPTY_RESPONSE)
        code: String,
        /// 失败摘要(展开详情「失败原因」)
        message: String,
        state: RetryState,
    },
}

/// 重试行状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryState {
    /// 等待退避(直播中带倒计时;重放为静态)
    Waiting,
    /// 退避结束、重发开始(llm/retry-started)
    Started,
    /// 退避中被取消(取消收尾且未见 started)
    Cancelled,
}

impl ChatNode {
    /// 稳定 key
    pub fn key(&self) -> &str {
        match self {
            ChatNode::User { key, .. }
            | ChatNode::Assistant { key, .. }
            | ChatNode::Tool { key, .. }
            | ChatNode::TurnTail { key, .. }
            | ChatNode::Context { key, .. }
            | ChatNode::Notice { key, .. }
            | ChatNode::Compaction { key, .. }
            | ChatNode::CompactStatus { key, .. }
            | ChatNode::Plan { key, .. }
            | ChatNode::Retry { key, .. } => key,
        }
    }
}

/// 队列预览单行化截断上限(展示面防巨型排队文本逐帧全量整形)
const QUEUE_PREVIEW_MAX_CHARS: usize = 240;

/// session/queue 帧 items → 队列投影(preview = text 块拼接;
/// 全部块均为文本才可编辑)
pub fn parse_queue_items(items: Vec<Value>) -> Vec<QueueEntry> {
    items
        .iter()
        .filter_map(|item| {
            let id = item["id"].as_str()?.to_string();
            let placement = match item["placement"].as_str() {
                Some("steering") => QueuePlacement::Steering,
                _ => QueuePlacement::Queued,
            };
            let blocks = item["message"]["content"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut raw = String::new();
            let mut all_text = true;
            for b in &blocks {
                match b["type"].as_str() {
                    Some("text") => raw.push_str(b["text"].as_str().unwrap_or_default()),
                    _ => all_text = false,
                }
            }
            // 显示面单行化:queue dock 行是固定单行设计,truncate 对硬换行
            // 失效(逐 \n 出行、各行皆短则不截断),多行原文会溢出行框被相邻
            // 层盖住;编辑面 text 保留原文不动
            let preview = one_line(&raw, QUEUE_PREVIEW_MAX_CHARS);
            let text = all_text.then_some(raw);
            Some(QueueEntry {
                id,
                placement,
                preview,
                text,
            })
        })
        .collect()
}

/// 队列/插队条目(session/queue 权威快照的 UI 投影;非持久节点)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    /// 条目 id(host 定位变更用)
    pub id: String,
    /// queued = 待运行(next-turn)/ steering = 中途插队(立即投递)
    pub placement: QueuePlacement,
    /// 文本预览(单行化:空白折叠 + 截断;展示面专用)
    pub preview: String,
    /// 纯文本(可编辑;含非文本块 = 不可编辑)
    pub text: Option<String>,
}

impl QueueEntry {
    /// 展示面完整文本:text(原始拼接)优先;含非文本块的条目不可编辑,
    /// 回落单行 preview(此类条目本就无完整原文可展)
    pub fn full_text(&self) -> &str {
        self.text.as_deref().unwrap_or(&self.preview)
    }
}

/// 乐观用户消息(prompt RPC 回执落地、`user/message` 事件未到)。
/// 直播态:重放不记,宿主重同步(subscribed)清空
#[derive(Debug, Clone)]
pub struct PendingUser {
    /// 宿主预分配消息 id(RPC 回执携带;user/message 载荷同 id → 原位替换)
    pub id: String,
    /// 发送文本(渲染与折叠用)
    pub text: String,
}

/// 队列条目落位
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuePlacement {
    /// 待运行(next-turn)
    Queued,
    /// 中途插队(立即投递)
    Steering,
}

/// 计划归档卡状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStatus {
    /// 调用派生(tool/call 落卡)尚未见 plan/submitted 确认;渲染同
    /// Pending,失败收口后转 Failed
    Draft,
    /// 已提交待批
    Pending,
    /// 已批准
    Approved,
    /// 已拒绝(留在 plan 模式;反馈已回传模型修订重提)
    Declined,
    /// 已取消/驳回
    Cancelled,
    /// 提交失败(校验/模式拒绝;失败的提交计划正文仍可见)
    Failed,
}

/// 摘要长度估算:分母 = 折叠前缀 token 的 1/4,夹在 [800, 6000] 字符。
/// 摘要(八节 checkpoint)与折叠前缀同量级但远短于它,直接用前缀做
/// 分母会让条几乎不动;这是**估算**,故百分比封顶 99% 由 done 宣告
/// 完成,悬停明细另给真实字符数。
const SUMMARY_CHARS_PER_PREFIX_TOKENS: f64 = 0.25;
/// 分母下限(字符)
const SUMMARY_TARGET_MIN_CHARS: f64 = 800.;
/// 分母上限(字符)
const SUMMARY_TARGET_MAX_CHARS: f64 = 6000.;

/// 压缩进度快照(compaction/progress 载荷;UI 进度条的数据面)
#[derive(Debug, Clone, PartialEq)]
pub struct CompactProgress {
    /// 相位:judge | summarize | commit | done | failed
    pub phase: String,
    /// 真实已生成正文字符数(单调不减)
    pub generated_chars: u64,
    /// 已耗时(毫秒)
    pub elapsed_ms: u64,
    /// 折叠前缀 token 估算(进度分母的来源)
    pub estimated_tokens: u64,
    /// 本次折叠的终点 seq(载荷 throughSeq;一次折叠内恒定,跨次不同)
    /// ——填充的值过渡按它作键:新一次压缩从零起涨,不退着走
    pub through_seq: u64,
}

impl CompactProgress {
    /// 是否终局相位(UI 据它清 / 收尾)
    pub fn terminal(&self) -> bool {
        matches!(self.phase.as_str(), "done" | "failed")
    }

    /// 进度百分比(0..=99;分子 = 真实字符数,分母 = 估算目标长度)
    pub fn percent(&self) -> f32 {
        let target = (self.estimated_tokens as f64 * SUMMARY_CHARS_PER_PREFIX_TOKENS)
            .clamp(SUMMARY_TARGET_MIN_CHARS, SUMMARY_TARGET_MAX_CHARS);
        ((self.generated_chars as f64 / target) * 100.0).clamp(0.0, 99.0) as f32
    }
}

/// 单会话投影状态
#[derive(Debug, Default)]
pub struct ChatState {
    /// 顺序节点流
    pub nodes: Vec<ChatNode>,
    /// 节点内容版本(任一节点的文本/思考就地变更即递增)。节点数与
    /// 末键之外的第三类变更:流式定稿把已有节点从空文本改到有文本,
    /// 行槽派生(答复切组/可见性)依赖文本内容,
    /// 行槽缓存签名须随内容变化失效
    pub content_ver: u64,
    /// todo 列表(todo/write 全量替换)
    pub todos: Vec<TodoItem>,
    /// 本地 running(turn/start~turn/end)
    pub running: bool,
    /// 队列/插队条目(session/queue 权威快照整体替换)
    pub queue: Vec<QueueEntry>,
    /// 计划模式(plan/mode)
    pub plan_mode: bool,
    /// 手动压缩进行中(/compact RPC 受理置位;compaction/summary|error
    /// 终局事件清位。瞬态不入节点:重放不重现进行态,只现终局行)
    pub compact_running: bool,
    /// 手动压缩排队中(回合进行时受理;驱动仅在 turn 间隙取压缩任务,
    /// turn/end 事件晋升为进行态)
    pub compact_queued: bool,
    /// 压缩进度(compaction/progress;瞬态:重放不重现,终局清位)
    pub compact_progress: Option<CompactProgress>,
    /// 刚完成压缩的标记行 key 与时刻(完成闪:标记行入场时条走满 +
    /// SUCCESS 闪,年龄门控——虚拟化重挂不重放)。纯 UI 元数据。
    pub compact_settled: Option<(String, std::time::Instant)>,
    /// 当前 turn 已收到的交付宣告(去重保序;turn/end 挂 TurnTail 产物网格)
    pub turn_deliverables: Vec<Deliverable>,
    /// 当前 turn 起始时刻(信封毫秒;turn/end 求轮墙钟用时,瞬态不入相等性)
    turn_started_ms: Option<i64>,
    /// 节点出生时刻(入场动画年龄门控:超龄不包动画,gpui list 虚拟化
    /// 重挂不重放)。纯 UI 元数据,不参与相等性。
    pub node_born: std::collections::HashMap<String, std::time::Instant>,
    /// 重试行退避截止时刻(直播帧到达时刻 + delayMs;渲染期推算剩余秒,
    /// 1s tick 只触发重绘)。纯 UI 元数据,不参与相等性;重放不记。
    pub retry_deadlines: std::collections::HashMap<String, std::time::Instant>,
    /// 乐观用户消息(prompt RPC 回执即插;`user/message` 事件帧到达按
    /// 载荷 id 去重替换——发送到回显不再等「落盘→认领→全量扫→事件帧」
    /// 的完整往返)。直播态,不参与相等性;重放不记
    pub pending_user: Vec<PendingUser>,
    /// 本 turn 已认领 pending(认领先于 turn/start;hook 拒绝路径
    /// turn/start→turn/end 无 user/message,pending 由此回收)
    pub(crate) pending_user_claimed: bool,
    /// 节点 key → nodes 下标索引(定位 O(1))。历史合并的 chunk 追加
    /// 原为每次 `position` 线性扫,O(节点数 × 事件数) 二次复杂度——
    /// 3k 节点 × 3 万 chunk ≈ 10⁸ 次 key 比较,是打开长会话主线程冻结
    /// 的第二来源。节点只追加与就地改、无删除/重排(全文件变更面核查),
    /// 索引随 push 维护即可,无需失效路径。
    node_index: std::collections::HashMap<String, usize>,
    /// 历史合并中(born 不记录:载入的历史行不做入场动画;仅方法内瞬态)
    merging: bool,
    /// 已载历史的最早截断 seq(下一页 `before_seq`;0 = 已到会话头)
    pub history_cut: u64,
    /// 是否还有更早历史页(session.history 响应回填)
    pub history_has_more: bool,
    /// ask_user_question 行状态(行键 `call:{seq}` → 相位/题目/答案)。
    /// 直播与历史同 fold:工具行摘要与「回答」重开入口的事实源;迟到
    /// 应答/超时/取消都经 ask 族事件收口,重放一致
    pub asks: std::collections::HashMap<String, AskRowState>,
}

/// ask 工具行相位(事件驱动:requested→Open,timed-out→Continued,
/// answered→Answered,cancelled→Cancelled)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskPhase {
    /// 等待作答(卡在场或已收起,行可重开)
    Open,
    /// 超时转持续(模型已拿 pending 结果;仍可答)
    Continued,
    /// 已答(行摘要 n/total,展开只读回看)
    Answered,
    /// 已取消
    Cancelled,
}

/// 一行 ask 的折叠状态
#[derive(Debug, Clone, PartialEq)]
pub struct AskRowState {
    /// 发起 rpc(行「回答」重开卡时按此应答)
    pub rpc_id: String,
    /// 相位
    pub phase: AskPhase,
    /// 原问题集(事件载荷原样;重开卡与回看共用)
    pub questions: Value,
    /// 超时截止(信封时间 + timeoutSec;阻塞/continued 无)
    pub deadline_ms: Option<i64>,
    /// 已答批(ask/answered 的 answers;未答 None)
    pub answers: Option<Value>,
}

/// 相等性排除 UI 元数据:同事件序列的两个状态节点/业务字段全同,
/// 但出生时刻(Instant)不同;`merging` 仅 merge_history 执行期内为真。
impl PartialEq for ChatState {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes
            && self.todos == other.todos
            && self.running == other.running
            && self.queue == other.queue
            && self.plan_mode == other.plan_mode
            && self.turn_deliverables == other.turn_deliverables
            && self.asks == other.asks
    }
}

impl ChatState {
    /// 历史尾窗折叠(以现有投影为基线;节点 key 幂等,直播帧先行安全)。
    /// 折叠后 running 复位(断连窗口外的中间态不保留)。
    pub fn merge_history(&mut self, events: impl IntoIterator<Item = SessionEvent>) {
        self.merging = true;
        for ev in events {
            self.apply(&ev);
        }
        self.merging = false;
        self.running = false;
        self.compact_running = false;
        self.compact_queued = false;
        // 乐观气泡是直播态:历史载入不回放(与进度行/完成闪同语义)
        self.pending_user.clear();
        self.pending_user_claimed = false;
        // 重放不重现瞬态:进度行与完成闪都是直播态(事件序里有 progress,
        // 但历史载入不该回放一条已经结束的进度条)
        self.compact_progress = None;
        self.compact_settled = None;
        // 清孤儿 born(被折叠掉的头窗节点;防跨会话累积)
        let live: std::collections::HashSet<&str> = self.nodes.iter().map(ChatNode::key).collect();
        self.node_born.retain(|k, _| live.contains(k.as_str()));
        self.retry_deadlines
            .retain(|k, _| live.contains(k.as_str()));
    }
    /// 把仍在「执行中」的调用冻结为「已停止」。
    ///
    /// 用于**冷历史**重放后:日志若停在回合中途(被杀/崩溃,没有 `turn/end`),
    /// 未落定的调用会永远停在 [`ToolState::Running`]——而渲染层为 Running
    /// 挂的是 `repeat()` 扫光动画,一个这样的节点就会让整窗以 60fps 永久
    /// 重绘(实测:CPU 60%+ 且空闲不停)。没有 live turn 再驱动它们,故冻结;
    /// 会话仍在运行时**不要**调用(留给 live 事件收尾)
    pub fn freeze_unfinished_calls(&mut self) {
        for n in &mut self.nodes {
            if let ChatNode::Tool { state, .. } = n
                && *state == ToolState::Running
            {
                *state = ToolState::Stopped;
            }
        }
    }

    /// ask 终局/相位事件 → 行状态(按 callId 定位;id 兜底 = 未建行则忽略)
    fn ask_row_mut(&mut self, data: &Value) -> Option<&mut AskRowState> {
        let call = data["callId"].as_str()?;
        self.asks.get_mut(&format!("call:{call}"))
    }

    /// 应用单个客方事件
    pub fn apply(&mut self, ev: &SessionEvent) {
        match ev.ty.as_str() {
            // 新回合清空任务列表(turn/start 置空,
            // turn/end 保留完成的清单可见)
            "turn/start" => {
                self.running = true;
                self.todos.clear();
                self.turn_started_ms = Some(ev.time);
                // 认领标记(乐观回收状态机):认领先于 turn/start,空闲
                // 发送的下一个 turn/start 必是其认领——hook 拒绝路径
                // (turn/start→turn/end 无 user/message)据此回收 pending
                if !self.pending_user.is_empty() {
                    self.pending_user_claimed = true;
                }
                // 新回合清掉上一个压缩的收尾态(失败行/完成闪不跨轮滞留)
                if self.compact_progress.as_ref().is_some_and(|p| p.terminal()) {
                    self.compact_progress = None;
                }
                self.compact_settled = None;
            }
            "turn/end" => {
                self.running = false;
                // 乐观回收:hook 拒绝的 turn(user/message 未到)不残留
                // 永久 pending 气泡;正常路径 user/message 已先到清空,
                // 此处仅复位认领标记。驱动认领 steer(宿主通知)优先于
                // pending,空闲期通知 turn 会夹在发送与认领之间——条目
                // 仍在队列快照 = 未被本 turn 认领,气泡保留待其自己的
                // user/message 原位替换;已出队且未落档 = 认领后被拒,
                // 照旧回收
                if self.pending_user_claimed {
                    let queued: std::collections::HashSet<&str> =
                        self.queue.iter().map(|e| e.id.as_str()).collect();
                    self.pending_user.retain(|p| queued.contains(p.id.as_str()));
                    self.pending_user_claimed = false;
                }
                // 排队中的压缩任务在回合结束后被驱动取走 → 晋升进行态
                if self.compact_queued {
                    self.compact_queued = false;
                    self.compact_running = true;
                }
                let kind = ev.data["reason"]["kind"].as_str();
                let aborted = kind == Some("aborted");
                let errored = kind == Some("error");
                // 终态收口:残留流式位熄灭(半截正文冻结——「已停止」pill
                // 与动作行得以定稿;引擎对中断/错误路径不发 assistant/message
                // 定稿,不在此熄灭则指示永不出现)
                if aborted || errored {
                    for n in self.nodes.iter_mut() {
                        if let ChatNode::Assistant { streaming, .. } = n {
                            *streaming = false;
                        }
                    }
                }
                // 取消/错误收尾:等待退避中的重试行翻转「已取消」;
                // 未落定的调用显式翻成「已停止」(amber 点,行上不残留
                // 运行扫光;错误收口同理,否则平铺段残留永久扫光)
                if aborted || errored {
                    for n in self.nodes.iter_mut() {
                        match n {
                            ChatNode::Retry { state, .. } if *state == RetryState::Waiting => {
                                *state = RetryState::Cancelled;
                            }
                            ChatNode::Tool { state, .. } if *state == ToolState::Running => {
                                *state = ToolState::Stopped;
                            }
                            _ => {}
                        }
                    }
                }
                // 错误终止(传输失败/悬挂超时):通告行替代收尾行
                if kind == Some("error") {
                    let detail = ev.data["reason"]["error"]["message"]
                        .as_str()
                        .map(str::to_string);
                    self.push_node(ChatNode::Notice {
                        key: format!("turn-error:{}", ev.seq),
                        kind: NoticeKind::TurnError { detail },
                    });
                } else {
                    // 工作区快照变更(turn/end 载荷;git 状态对比产出,
                    // bash 创建文件的盲区兜底):path 已在集合则跳过——
                    // present/diff 已给出更丰富的描述/统计,git 只补缺席。
                    // untracked 新文件带行数统计(added/removed)
                    if let Some(changes) = ev.data["changes"].as_array() {
                        for c in changes {
                            let Some(p) = c["path"].as_str() else {
                                continue;
                            };
                            if self.turn_deliverables.iter().any(|d| d.path == p) {
                                continue;
                            }
                            let stat = match (c["added"].as_u64(), c["removed"].as_u64()) {
                                (Some(a), Some(r)) => Some((a, r)),
                                _ => None,
                            };
                            self.turn_deliverables.push(Deliverable {
                                path: p.to_string(),
                                description: None,
                                stat,
                                announced: false,
                            });
                        }
                    }
                    let deliverables = std::mem::take(&mut self.turn_deliverables);
                    let run_ms = self.turn_started_ms.map_or(0, |t0| (ev.time - t0).max(0));
                    self.turn_started_ms = None;
                    self.push_node(ChatNode::TurnTail {
                        key: format!("turn-end:{}", ev.seq),
                        aborted,
                        turn: ev.data["turn"].as_u64().unwrap_or(0),
                        ended_ms: ev.time,
                        run_ms,
                        deliverables,
                    });
                }
            }
            "user/message" => {
                // 分流(分类权威 source.kind):kind=user → 真实用户
                // 消息;否则注入上下文 → 折叠「注入行」。事件序已由引擎保证
                // 「真实用户先、注入后」,故无需 buffering,按 seq 直接追加。
                let kind = ev.data["source"]["kind"].as_str().unwrap_or("user");
                if kind == "user" {
                    self.push_node(ChatNode::User {
                        key: format!("user:{}", ev.seq),
                        text: content_text(&ev.data["content"]),
                        images: image_blocks(&ev.data["content"]),
                        files: file_blocks(&ev.data["content"]),
                        time: ev.time,
                    });
                    // 乐观气泡原位替换:载荷 id 与 RPC 回执 id 同源
                    // (宿主预分配贯通);历史重放的旧消息 id 不会命中
                    // 现存 pending,天然幂等
                    if let Some(id) = ev.data["id"].as_str() {
                        self.pending_user.retain(|p| p.id != id);
                    }
                } else if matches!(
                    kind,
                    "subagent-settled" | "subagent-message" | "shell-job-settled" | "ask-answer"
                ) {
                    // 结算/回发通知是**模型侧 turn 输入**(steer 注入),
                    // 不是对话内容:不建节点,转录完全不渲染(与 Claude
                    // Code 的 task-notification 同款形态——通知给模型,
                    // 用户看任务面板)。直播帧与历史折叠同走本分支,一处
                    // 判定即无「先渲染后折叠」的闪现;历史里消息本体仍在
                    // (模型可见),只是不进 UI
                } else {
                    self.push_node(ChatNode::Context {
                        key: format!("ctx:{}", ev.seq),
                        content: content_text(&ev.data["content"]),
                        source: ev.data["source"].clone(),
                    });
                }
            }
            // ask 族生命周期:行状态机折叠(无 callId 的骑通道问询不建行)
            "ask/requested" => {
                let Some(call) = ev.data["callId"].as_str() else {
                    return;
                };
                let timeout_sec = ev.data["timeoutSec"].as_i64().unwrap_or(-1);
                let row = AskRowState {
                    rpc_id: ev.data["id"].as_str().unwrap_or_default().to_string(),
                    phase: AskPhase::Open,
                    questions: ev.data["questions"].clone(),
                    deadline_ms: (timeout_sec > 0)
                        .then(|| ev.time + timeout_sec.saturating_mul(1000)),
                    answers: None,
                };
                self.asks.insert(format!("call:{call}"), row);
            }
            "ask/timed-out" => {
                if let Some(row) = self.ask_row_mut(&ev.data) {
                    row.phase = AskPhase::Continued;
                    row.deadline_ms = None;
                }
            }
            "ask/answered" => {
                if let Some(row) = self.ask_row_mut(&ev.data) {
                    row.phase = AskPhase::Answered;
                    row.deadline_ms = None;
                    row.answers = Some(ev.data["answers"].clone());
                }
            }
            "ask/cancelled" => {
                if let Some(row) = self.ask_row_mut(&ev.data) {
                    row.phase = AskPhase::Cancelled;
                    row.deadline_ms = None;
                }
            }
            "agent/inbox/spliced" => {
                // 队列簿记(durable inbox):入队/编辑/转移的 inserted
                // 是重放素材,不是对话内容——排队条目经 session/queue 帧
                // 呈现,认领后由 user/message 渲染(避免重启后双渲染)
            }
            "assistant/chunk" => {
                let text = ev.data["chunk"]["text"].as_str().unwrap_or_default();
                if text.is_empty() {
                    return;
                }
                self.content_ver = self.content_ver.wrapping_add(1);
                self.with_streaming_node(&ev.data, |node| {
                    if let ChatNode::Assistant {
                        text: t, text_ver, ..
                    } = node
                    {
                        t.push_str(text);
                        *text_ver = text_ver.wrapping_add(1);
                    }
                });
            }
            "assistant/reasoning" => {
                let text = ev.data["text"].as_str().unwrap_or_default();
                if text.is_empty() {
                    return;
                }
                self.content_ver = self.content_ver.wrapping_add(1);
                self.with_streaming_node(&ev.data, |node| {
                    // 增量是片段(逐 token,engine 逐条落档)——直接拼接;
                    // 换行属于内容本身
                    if let ChatNode::Assistant { reasoning, .. } = node {
                        reasoning.push_str(text);
                    }
                });
            }
            // 流式残段丢弃标记(重试前):清空该步流式缓冲,与引擎的
            // 累积重置同序——重放与实况同一可见语义(引擎重发前直接
            // 丢弃部分 chunks,RS 日志只追加,以标记达成)
            "assistant/stream-reset" => {
                let key = stream_key(&ev.data);
                if let Some(ix) = self.position(&key)
                    && let ChatNode::Assistant {
                        text,
                        text_ver,
                        reasoning,
                        streaming,
                        ..
                    } = &mut self.nodes[ix]
                {
                    text.clear();
                    *text_ver = text_ver.wrapping_add(1);
                    reasoning.clear();
                    *streaming = true;
                    self.content_ver = self.content_ver.wrapping_add(1);
                }
            }
            // LLM 重试:落折叠行(直播记退避截止时刻供倒计时;重放不记)
            "llm/retry" => {
                let key = format!("retry:{}", ev.seq);
                self.push_node(ChatNode::Retry {
                    key,
                    retry: ev.data["retry"].as_u64().unwrap_or(0) as u32,
                    max_retries: ev.data["maxRetries"].as_u64().unwrap_or(0) as u32,
                    delay_ms: ev.data["delayMs"].as_u64().unwrap_or(0),
                    code: ev.data["code"].as_str().unwrap_or_default().to_string(),
                    message: ev.data["message"].as_str().unwrap_or_default().to_string(),
                    state: RetryState::Waiting,
                });
                if !self.merging {
                    let deadline = std::time::Instant::now()
                        + std::time::Duration::from_millis(
                            ev.data["delayMs"].as_u64().unwrap_or(0),
                        );
                    self.retry_deadlines
                        .insert(format!("retry:{}", ev.seq), deadline);
                }
            }
            // 退避结束、重发开始:最后一个等待中的重试行翻转「已重试」
            "llm/retry-started" => {
                if let Some(ChatNode::Retry { state, .. }) = self.nodes.iter_mut().rev().find(|n| {
                    matches!(
                        n,
                        ChatNode::Retry {
                            state: RetryState::Waiting,
                            ..
                        }
                    )
                }) {
                    *state = RetryState::Started;
                }
            }
            "assistant/message" => {
                let key = stream_key(&ev.data);
                let text = content_text(&ev.data["message"]["content"]);
                let usage = ev.data.get("usage").filter(|u| !u.is_null()).cloned();
                let message_id = ev.data["message"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                // 定稿:流式节点替换为终值(无 chunk 时也直接建)
                match self.position(&key) {
                    Some(ix) => {
                        if let ChatNode::Assistant {
                            text: t,
                            text_ver,
                            streaming,
                            usage: u,
                            message_id: mid,
                            ..
                        } = &mut self.nodes[ix]
                        {
                            if !text.is_empty() {
                                *t = text;
                                *text_ver = text_ver.wrapping_add(1);
                                self.content_ver = self.content_ver.wrapping_add(1);
                            }
                            *streaming = false;
                            if usage.is_some() {
                                *u = usage;
                            }
                            if !message_id.is_empty() {
                                *mid = message_id.clone();
                            }
                        }
                    }
                    None => {
                        self.push_node(ChatNode::Assistant {
                            key,
                            text,
                            text_ver: 1,
                            reasoning: String::new(),
                            streaming: false,
                            usage,
                            message_id,
                        });
                    }
                }
            }
            "tool/call" => {
                let call_id = ev.data["callId"].as_str().unwrap_or_default().to_string();
                let name = ev.data["name"].as_str().unwrap_or_default().to_string();
                let arguments = ev.data["arguments"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                self.push_node(ChatNode::Tool {
                    summary: liuma_core::export::summarize_call(&name, &arguments),
                    key: format!("call:{call_id}"),
                    view: ev.data.get("view").filter(|v| !v.is_null()).cloned(),
                    name: name.clone(),
                    state: ToolState::Running,
                    arguments: arguments.clone(),
                    output: None,
                    images: Vec::new(),
                });
                // 计划卡调用派生:exit_plan_mode 的提交即出卡,
                // 失败路径计划正文不再只活在 80 字符摘要里。参数解析失败
                // 不出卡(与 plan/submitted 同判);正文以 plan/submitted
                // 为权威,此处仅草稿态
                if name == "exit_plan_mode"
                    && let Ok(args) = serde_json::from_str::<Value>(&arguments)
                    && let Some(plan) = args["plan"].as_str().filter(|p| !p.is_empty())
                {
                    self.push_node(ChatNode::Plan {
                        key: format!("plan-call:{call_id}"),
                        plan: plan.to_string(),
                        status: PlanStatus::Draft,
                    });
                }
            }
            "tool/result" => {
                // message.content[0].toolCallId 配对
                let call_id = ev.data["message"]["content"][0]["toolCallId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let is_error = ev.data["message"]["content"][0]["isError"].as_bool();
                let output = content_text(&ev.data["message"]["content"][0]["content"]);
                // exit_plan_mode 错误结果的计划卡收口标记(节点借用结束后生效)
                let mut plan_call_failed = false;
                if let Some(ix) = self.position(&format!("call:{call_id}"))
                    && let ChatNode::Tool {
                        state,
                        output: o,
                        view,
                        images,
                        name,
                        ..
                    } = &mut self.nodes[ix]
                {
                    *state = if is_error == Some(true) {
                        ToolState::Error
                    } else {
                        ToolState::Done
                    };
                    *o = Some(output);
                    // 计划卡失败收口在节点借用结束后执行(见块尾):
                    // exit_plan_mode 错误结果且未见 plan/submitted → Failed
                    plan_call_failed = is_error == Some(true) && name == "exit_plan_mode";
                    // result 侧视图权威替换:在场覆盖 call 意图,缺席清除
                    // (如编辑失败无 diff → 通用卡)
                    *view = ev.data.get("view").filter(|v| !v.is_null()).cloned();
                    // 结果图片(MCP 图片桥):引用数组权威替换
                    *images = ev
                        .data
                        .get("images")
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                    // 交付收集 = present 宣告 ∪ diff 写入的**并集**
                    // (视图驱动,不 switch 工具名;失败 is_error 不收)。
                    // 两层语义正交:present 宣告 = 交付层(描述,后到
                    // 覆盖),diff 写入 = 变更层(+N -M 统计,后到覆盖;
                    // 兼作改动卡的兜底角色)。字段各自动更新,相遇时
                    // 互补而非互斥。
                    if is_error != Some(true)
                        && let Some(v) = &*view
                    {
                        if v["card"].as_str() == Some("present")
                            && let Some(p) = v["path"].as_str()
                        {
                            let desc = v["description"].as_str().map(str::to_string);
                            match self.turn_deliverables.iter_mut().find(|d| d.path == p) {
                                Some(d) => {
                                    d.description = desc;
                                    d.announced = true;
                                }
                                None => {
                                    self.turn_deliverables.push(Deliverable {
                                        path: p.to_string(),
                                        description: desc,
                                        stat: None,
                                        announced: true,
                                    });
                                }
                            }
                        } else if v["card"].as_str() == Some("diff")
                            && let Some(diffs) = v["diffs"].as_array()
                        {
                            for d in diffs {
                                if let Some(p) = d["path"].as_str() {
                                    // 最后一次编辑的统计(最终态语义);
                                    // 新建(old 缺席)= +N -0
                                    let stat = Some((
                                        d["newText"]
                                            .as_str()
                                            .map_or(0, |t| t.lines().count() as u64),
                                        d["oldText"]
                                            .as_str()
                                            .map_or(0, |t| t.lines().count() as u64),
                                    ));
                                    match self.turn_deliverables.iter_mut().find(|x| x.path == p) {
                                        Some(x) => x.stat = stat,
                                        None => self.turn_deliverables.push(Deliverable {
                                            path: p.to_string(),
                                            description: None,
                                            stat,
                                            announced: false,
                                        }),
                                    }
                                }
                            }
                        }
                    }
                }
                // 计划卡失败收口:错误结果且草稿卡仍在(未见
                // plan/submitted)→ Failed,计划正文保留可见
                if plan_call_failed
                    && let Some(ChatNode::Plan { status, .. }) =
                        self.nodes.iter_mut().rev().find(|n| {
                            matches!(
                                n,
                                ChatNode::Plan {
                                    status: PlanStatus::Draft,
                                    ..
                                }
                            )
                        })
                {
                    *status = PlanStatus::Failed;
                }
            }
            // 计划归档四件:submitted 把就近调用派生草稿卡转正(同一提交
            // 只一张卡;正文以本事件为权威);无草稿卡(旧日志/参数解析
            // 失败)退回落新卡。approved/declined/cancelled 更新最后一个
            // 待批节点的状态(事件序保证配对)
            "plan/submitted" => {
                let plan = ev.data["plan"].as_str().unwrap_or_default().to_string();
                if let Some(ChatNode::Plan {
                    plan: p, status, ..
                }) = self.nodes.iter_mut().rev().find(|n| {
                    matches!(
                        n,
                        ChatNode::Plan {
                            status: PlanStatus::Draft,
                            ..
                        }
                    )
                }) {
                    *p = plan;
                    *status = PlanStatus::Pending;
                } else {
                    self.push_indexed(ChatNode::Plan {
                        key: format!("plan:{}", ev.seq),
                        plan,
                        status: PlanStatus::Pending,
                    });
                }
            }
            // 压缩标记行(历史折叠落档;标记行不
            // 替换被折叠的转写行,展开看摘要)。终局清进行/排队位
            "compaction/summary" => {
                self.compact_running = false;
                self.compact_queued = false;
                if self.compact_progress.take().is_some() {
                    // 完成闪:有进度会话收尾才闪(重放/无进度路径不闪)
                    self.compact_settled =
                        Some((format!("cpt:{}", ev.seq), std::time::Instant::now()));
                }
                self.push_indexed(ChatNode::Compaction {
                    key: format!("cpt:{}", ev.seq),
                    items: ev.data["items"].as_u64(),
                    tokens: ev.data["shadowedTokens"].as_u64(),
                    pruned: ev.data["prunedItems"].as_u64(),
                });
            }
            // 压缩进度(相位 + 真实已生成字符数;引擎按 200ms/64 字符
            // 节流)。进行相位置位并驱动进度行;done 只清进度(summary
            // 先到,完成闪挂在标记行);failed 留一行「压缩未完成」——
            // 自动路径的失败没有 compaction/error,这里是唯一信号
            "compaction/progress" => {
                let phase = ev.data["phase"].as_str().unwrap_or_default();
                let progress = CompactProgress {
                    phase: phase.to_string(),
                    generated_chars: ev.data["generatedChars"].as_u64().unwrap_or(0),
                    elapsed_ms: ev.data["elapsedMs"].as_u64().unwrap_or(0),
                    estimated_tokens: ev.data["estimatedTokens"].as_u64().unwrap_or(0),
                    through_seq: ev.data["throughSeq"].as_u64().unwrap_or(0),
                };
                match phase {
                    "done" => {
                        self.compact_progress = None;
                        self.compact_running = false;
                        self.compact_queued = false;
                    }
                    "failed" => {
                        self.compact_running = false;
                        self.compact_queued = false;
                        self.compact_progress = Some(progress);
                    }
                    _ => {
                        self.compact_running = true;
                        self.compact_queued = false;
                        self.compact_progress = Some(progress);
                    }
                }
            }
            // 压缩终局失败/空(kind 区分:empty=无历史可压 → 中性状态行,
            // 文案渲染期换词典(宿主常量是英文;照 `(tool call only)` 先例,
            // 事件原文不动);error=真实失败 → 红色告警行,文本=消息原文
            // (错误态直显 settlement))
            "compaction/error" => {
                self.compact_running = false;
                self.compact_queued = false;
                let msg = ev.data["message"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| t!("chat.unknown_error").into_owned());
                if ev.data["kind"].as_str() == Some("empty") {
                    self.push_node(ChatNode::CompactStatus {
                        key: format!("cpt-empty:{}", ev.seq),
                    });
                } else {
                    self.push_node(ChatNode::Notice {
                        key: format!("cpt-err:{}", ev.seq),
                        kind: NoticeKind::Compaction {
                            text: msg.to_string(),
                        },
                    });
                }
            }
            "plan/approved" | "plan/declined" | "plan/cancelled" => {
                let status = match ev.ty.as_str() {
                    "plan/approved" => PlanStatus::Approved,
                    "plan/declined" => PlanStatus::Declined,
                    _ => PlanStatus::Cancelled,
                };
                // 事件序保证配对:更新最后一个待批计划节点 →
                // 归档卡状态徽标随之变化(拒绝/取消的界面反馈);
                // Draft 一并防御(终局先于 submitted 的异常序)
                if let Some(ChatNode::Plan { status: s, .. }) =
                    self.nodes.iter_mut().rev().find(|n| {
                        matches!(
                            n,
                            ChatNode::Plan {
                                status: PlanStatus::Pending | PlanStatus::Draft,
                                ..
                            }
                        )
                    })
                {
                    *s = status;
                }
            }
            "todo/write" => {
                self.todos = ev.data["todos"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .map(|t| TodoItem {
                                content: t["content"].as_str().unwrap_or_default().into(),
                                status: t["status"].as_str().unwrap_or("pending").into(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            "plan/mode" => {
                self.plan_mode = ev.data["active"].as_bool().unwrap_or(false);
            }
            _ => {}
        }
    }

    /// 尾部追加已定位的节点并登记 key 索引(调用方负责 key 去重语义)
    fn push_indexed(&mut self, node: ChatNode) -> usize {
        self.nodes.push(node);
        let ix = self.nodes.len() - 1;
        // node 已移入 nodes,借尾元素 key 登记(免额外克隆)
        let key = self.nodes[ix].key().to_string();
        self.node_index.insert(key, ix);
        ix
    }

    /// 尾部追加节点(key 去重:同 key 已存在则跳过——历史/直播重放幂等)
    pub(crate) fn push_node(&mut self, node: ChatNode) {
        if self.position(node.key()).is_some() {
            return;
        }
        self.record_born(node.key());
        self.push_indexed(node);
    }

    /// 头窗拼接:更早历史页折出的投影节点**前插**(「加载更早」)。
    /// 节点 key 为绝对 turn/step(翻译层 prime 过前缀),无需重编号;
    /// key 去重天然防边界轮重复;node_index 整体重建(全体下移)
    pub fn prepend_history(&mut self, older: ChatState) {
        let mut nodes = older.nodes;
        nodes.append(&mut self.nodes);
        self.nodes = nodes;
        self.node_index.clear();
        for (ix, node) in self.nodes.iter().enumerate() {
            self.node_index.insert(node.key().to_string(), ix);
        }
    }

    /// 记录节点出生(仅直播帧;历史合并载入的行不做入场动画)
    fn record_born(&mut self, key: &str) {
        if !self.merging {
            self.node_born
                .entry(key.to_string())
                .or_insert_with(std::time::Instant::now);
        }
    }

    /// 流式节点定位/创建(assistant chunk/reasoning 目标)
    fn with_streaming_node(&mut self, data: &Value, f: impl FnOnce(&mut ChatNode)) {
        let key = stream_key(data);
        let ix = match self.position(&key) {
            Some(ix) => ix,
            None => {
                self.record_born(&key);
                self.push_indexed(ChatNode::Assistant {
                    key,
                    text: String::new(),
                    text_ver: 0,
                    reasoning: String::new(),
                    streaming: true,
                    usage: None,
                    message_id: String::new(),
                })
            }
        };
        f(&mut self.nodes[ix]);
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.node_index.get(key).copied()
    }

    // 回合用量摘要已退役(旧「耗时 · 首 token · tok/s」文本行):轮尾
    // 统计改由 turn_usage 桶驱动 pill + 详情卡
}

/// 零高节点:空正文且无思考的定稿 Assistant(纯 tool_calls 步的
/// assistant/message 占位)——渲染不产出任何可见内容,行槽仍会为它
/// 生成成员行,渲染层据此整行跳过(否则 py(8) 留 16px 空隙,
/// 展开组行间疏密不均)。
pub(crate) fn invisible_node(n: &ChatNode) -> bool {
    match n {
        // 注入行(AGENTS.md / runtime-context / skill 目录 / 时钟 / 后台
        // 任务通知)**不进聊天流**:可见性判据对 context 节点只放行携带
        // 工具增删的条目,系统提示与普通注入一律不产行。注入仍是
        // **过程项**(不切组),只是没有可见行;原文在检查器/轨迹里可查。
        ChatNode::Context { .. } => true,
        ChatNode::Assistant {
            text,
            reasoning,
            streaming,
            ..
        } => text.is_empty() && reasoning.is_empty() && !streaming,
        _ => false,
    }
}

/// 直播组保留键(未收口尾段的合成组键;turn key 域为 `turn-end:<seq>`
/// 形,前缀控制字符保证永不与之相撞)
pub(crate) const LIVE_TURN_KEY: &str = "\u{0}live";

/// 直播组头活动归类(组头标签 + 活动图标;无运行工具时回退 thinking)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ProcessActivity {
    /// 正在分析请求(无运行工具的回退)
    Thinking,
    /// 正在读取文件
    Read,
    /// 正在读取图片
    ReadImage,
    /// 正在写入文件
    Write,
    /// 正在编辑文件
    Edit,
    /// 正在搜索代码
    Search,
    /// 正在运行命令
    Commands,
    /// 正在运行代码
    Code,
    /// 正在搜索网页
    WebSearch,
    /// 正在访问网页
    WebFetch,
    /// 正在协调子智能体
    Subagents,
    /// 正在更新计划
    Plan,
    /// 等待你的操作
    Questions,
    /// 正在调用工具(未归类兜底)
    Tools,
}

/// 工具名 → 活动归类(组头标签口径;shell 工具模型面名随平台,
/// 与 [`crate::kits::icons::tool_path`] 的图标归类同源不同用)
pub(crate) fn activity_of(name: &str) -> ProcessActivity {
    if name == liuma_sandbox::shell::tool_name() || name == "bash" || name == "shell" {
        return ProcessActivity::Commands;
    }
    match name {
        "file_read" | "read" => ProcessActivity::Read,
        "read_image" => ProcessActivity::ReadImage,
        "grep" | "glob" | "file_search" => ProcessActivity::Search,
        "write" => ProcessActivity::Write,
        "file_edit" | "edit" => ProcessActivity::Edit,
        "code" => ProcessActivity::Code,
        "web_search" => ProcessActivity::WebSearch,
        "web_fetch" => ProcessActivity::WebFetch,
        "subagent" | "subagent_list" => ProcessActivity::Subagents,
        "todo_write" | "goal" => ProcessActivity::Plan,
        "ask" | "ask_user_question" => ProcessActivity::Questions,
        _ => ProcessActivity::Tools,
    }
}

/// 组头详情截断上限(字符)
const LIVE_DETAIL_MAX_CHARS: usize = 160;

/// 直播组头详情:参数 JSON 按展示键序取首个非空值(字符串或字符串
/// 数组),空白折叠、超长截断。取值键序 = 人读参数优先(标题/描述/
/// 任务),命令与路径殿后
pub(crate) fn live_detail(arguments: &str) -> Option<String> {
    const DETAIL_KEYS: [&str; 20] = [
        "title",
        "description",
        "objective",
        "task",
        "task_name",
        "name",
        "question",
        "questions",
        "prompt",
        "message",
        "command",
        "cmd",
        "queries",
        "query",
        "pattern",
        "url",
        "uri",
        "file_path",
        "path",
        "target",
    ];
    let args: Value = serde_json::from_str(arguments).ok()?;
    for key in DETAIL_KEYS {
        let Some(v) = args.get(key) else {
            continue;
        };
        let text = match v {
            Value::String(s) => Some(s.as_str().to_string()),
            Value::Array(a) if !a.is_empty() && a.iter().all(|i| i.is_string()) => Some(
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            _ => None,
        };
        if let Some(t) = text {
            let normalized = t.split_whitespace().collect::<Vec<_>>().join(" ");
            if !normalized.is_empty() {
                return Some(truncate_live_detail(&normalized));
            }
        }
    }
    None
}

/// 按字符截断加省略号(截断点去尾空白)
fn truncate_live_detail(s: &str) -> String {
    if s.chars().count() <= LIVE_DETAIL_MAX_CHARS {
        return s.to_string();
    }
    let cut: String = s.chars().take(LIVE_DETAIL_MAX_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// 思考摘要去强调标记(`**` 删除;反引号等其余标记原样保留)
fn strip_bold(s: &str) -> String {
    s.replace("**", "")
}

/// 空行分段范围(段分隔 = 换行 + 空白列 + 换行;返回 `(起, 止)`
/// 字节区间,不含分隔序列)
fn paragraph_ranges(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\n' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < b.len() && matches!(b[j], b' ' | b'\t' | b'\r') {
            j += 1;
        }
        if j < b.len() && b[j] == b'\n' {
            ranges.push((start, i));
            start = j + 1;
            i = start;
        } else {
            i += 1;
        }
    }
    ranges.push((start, b.len()));
    ranges
}

/// 流式思考摘要:最后一个**首行已收行**段落的首行(去 `**`)。段落
/// 首行写完(段内有换行,或段落已被空行分隔收口)才参与;全部行未
/// 收行时为空——摘要随段落收行逐段前进,不随流内逐字抖动
pub(crate) fn streaming_think_summary(text: &str) -> String {
    let ranges = paragraph_ranges(text);
    let last = ranges.len().saturating_sub(1);
    ranges
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(idx, &(s, e))| match text[s..e].find('\n') {
            Some(off) => Some(text[s..s + off].trim()),
            // 单行段:被分隔序列收口的段,其首行必已收行(分隔以换行
            // 起始);唯尾段例外——尾段行未写完不参与
            None if idx < last => Some(text[s..e].trim()),
            None => None,
        })
        .find(|l| !l.is_empty())
        .map(strip_bold)
        .unwrap_or_default()
}

/// 定稿思考摘要:首个非空行(去 `**`)
pub(crate) fn settled_think_summary(text: &str) -> String {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| strip_bold(l.trim()))
        .unwrap_or_default()
}

/// 直播组头:`(活动, 详情)`。段内最后运行中工具的归类 + 参数详情;
/// 无运行工具回退 thinking + 最后一段已完成思考首行(运行中工具缺
/// 详情不回退——标题单独成立)
pub(crate) fn live_header(
    nodes: &[ChatNode],
    first: usize,
    last: usize,
) -> (ProcessActivity, Option<String>) {
    let mut activity = ProcessActivity::Thinking;
    let mut detail = None;
    let range = nodes.get(first..=last).unwrap_or(&[]);
    for node in range.iter().rev() {
        if let ChatNode::Tool {
            name,
            state: ToolState::Running,
            arguments,
            ..
        } = node
        {
            activity = activity_of(name);
            detail = live_detail(arguments);
            break;
        }
    }
    if activity == ProcessActivity::Thinking {
        for node in range.iter().rev() {
            if let ChatNode::Assistant { reasoning, .. } = node
                && !reasoning.is_empty()
            {
                let summary = streaming_think_summary(reasoning);
                if !summary.is_empty() {
                    detail = Some(summary);
                }
                break;
            }
        }
    }
    (activity, detail)
}

/// 行槽内助手节点的可见部分。回复正文会**切开**过程组、思考行留在
/// 组内——同一节点因此在槽层可能只露一半。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodePart {
    /// 整块(非助手节点;或思考/正文只有其一)
    Full,
    /// 仅思考行(过程组内;正文已切开在组外)
    Reasoning,
    /// 仅正文(过程组外的助手回复)
    Body,
}

/// 轮结束口径(轮控制行文案与折叠默认值的来源)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    /// 正常完成(有定稿答复):默认收拢,点控制行展开
    Completed,
    /// 用户中断:恒展开(中断语义由「已停止」pill 承担,过程不藏)
    Aborted,
    /// 错误收尾:恒展开
    Failed,
}

/// 渲染行槽(读取层派生):`ChatNode` 平铺流 → 虚拟化列表行。
/// 每次「连续过程运行」收进一个**组座位**(组头 + 限高滚动体);
/// 助手回复正文留在组外(并由此切开相邻两组);收口轮在多组之前
/// 多一行**轮控制行**。nodes 本体不动(增量投影/merge 幂等根基)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowSlot {
    /// 平铺节点(携带节点下标与可见部分;debug selector/element id
    /// 用原始序号)
    Node {
        /// 节点下标
        ix: usize,
        /// 可见部分(Full = 整块)
        part: NodePart,
    },
    /// 轮控制行:「已完成，用时 X」/「已停止」/「处理失败」。
    /// 折叠态只留这一行 + 最终答复;中断/错误轮不折叠。
    TurnHead {
        /// 收口节点 key(turn-end:<seq> / turn-error:<seq>)
        turn_key: String,
        /// 结束口径
        end: TurnEnd,
        /// 轮墙钟用时(毫秒;0 = 未知)
        run_ms: u64,
    },
    /// 过程组座位:一次连续过程运行(`first..=last` 全是过程项,回复
    /// 正文已在槽层切开)。
    Group {
        /// 组键(按运行起点稳定:`g:<first>`;开合与滚动句柄按它存)
        key: String,
        /// 所属轮键(直播段为 [`LIVE_TURN_KEY`])
        turn_key: String,
        /// 运行内首成员下标
        first: usize,
        /// 运行内末成员下标
        last: usize,
        /// 运行已收口(其后有回复正文,或整轮已收口):组头走分类并词、
        /// 不带扫光;未收口的尾段运行才是「正在X · 详情」
        closed: bool,
        /// 展开态(默认收拢成一行组头,点开才铺成员)
        open: bool,
    },
}

/// 过程项:注入上下文 / 工具调用 / 重试 / **不带正文**的助手步。
///
/// 只有带正文的助手步才是组边界。不带正文的助手步(纯 tool_calls 步、
/// 正文与思考都空)属于过程:它只是没有可见行,**不得切断相邻工具**——
/// 否则「同一段连续过程」会被切成好几个组(实测:一次 git 状态检查 +
/// 一次读文件被拆成「执行了命令」「已读取文件」两个组头)。
fn is_process_node(n: &ChatNode) -> bool {
    match n {
        ChatNode::Context { .. } | ChatNode::Tool { .. } | ChatNode::Retry { .. } => true,
        ChatNode::Assistant { text, .. } => text.is_empty(),
        _ => false,
    }
}

/// 段收口:从 `start` 起第一个收口节点(含)之后的排他下标 + 结束口径。
/// 无收口 = 直播段(未收口尾段)。
fn segment_end(nodes: &[ChatNode], start: usize) -> (usize, Option<(TurnEnd, String, u64)>) {
    for (k, n) in nodes.iter().enumerate().skip(start) {
        match n {
            ChatNode::TurnTail {
                key,
                aborted,
                run_ms,
                ..
            } => {
                let end = if *aborted {
                    TurnEnd::Aborted
                } else {
                    TurnEnd::Completed
                };
                return (k + 1, Some((end, key.clone(), (*run_ms).max(0) as u64)));
            }
            // 只有轮错误通告是段的收口;压缩/本地通告是段内普通行
            ChatNode::Notice {
                key,
                kind: NoticeKind::TurnError { .. },
            } => {
                return (k + 1, Some((TurnEnd::Failed, key.clone(), 0)));
            }
            _ => {}
        }
    }
    (nodes.len(), None)
}

/// 节点流 → 渲染行槽(纯函数)。
///
/// 分段:「段」= 上一收口节点之后至下一收口之间的全部节点(收口节点
/// 属前段)。段内再按**过程运行**切组:过程项(Context / Tool / Retry /
/// 只有思考的助手步)连续成一组;带正文的助手步是边界——正文平铺在
/// 组外,它的思考行留在组内(同一助手步在槽层只露正文半边)。
///
/// 每段:轮前散件(attach 基线注入等)与首个用户消息平铺 → 收口段
/// 一行轮控制行 → 组与正文按原序。正常完成且未展开的轮收拢成控制行
/// 加最终答复;中断/错误收口轮不折叠(过程不藏,「已停止」/错误行
/// 自己交代结局);末尾未收口段 = 直播段,无控制行、组恒在。
pub fn build_row_slots(
    nodes: &[ChatNode],
    open_turns: &std::collections::HashSet<String>,
    open_groups: &std::collections::HashSet<String>,
) -> Vec<RowSlot> {
    let mut slots: Vec<RowSlot> = Vec::with_capacity(nodes.len());
    let mut i = 0;
    while i < nodes.len() {
        let (seg_end, ended) = segment_end(nodes, i);
        // 段内首个用户消息 = 轮次开始;其前的段成员(attach 基线注入等)
        // 不属于任何轮,连同用户消息一起平铺
        let first_user = (i..seg_end).find(|&k| matches!(nodes[k], ChatNode::User { .. }));
        let proc_start = first_user.map_or(i, |u| u + 1);
        for k in i..proc_start {
            slots.push(RowSlot::Node {
                ix: k,
                part: NodePart::Full,
            });
        }
        i = seg_end;
        let Some((end, turn_key, run_ms)) = ended else {
            // 直播段:无控制行,过程照常成组
            push_runs(
                nodes,
                proc_start,
                seg_end,
                LIVE_TURN_KEY,
                false,
                open_groups,
                &mut slots,
            );
            continue;
        };
        // 空轮(只有收口节点:无过程项也无回复)不产控制行——没有可收的
        // 东西,一行禁用的「已停止」只是噪声
        let has_content = nodes[proc_start..seg_end].iter().any(|n| {
            is_process_node(n) || matches!(n, ChatNode::Assistant { text, .. } if !text.is_empty())
        });
        if !has_content {
            for k in proc_start..seg_end {
                slots.push(RowSlot::Node {
                    ix: k,
                    part: NodePart::Full,
                });
            }
            continue;
        }
        // 正常完成 + 未点开 → 收拢:控制行 + 回复正文,过程组收起
        let folded = end == TurnEnd::Completed && !open_turns.contains(&turn_key);
        slots.push(RowSlot::TurnHead {
            turn_key: turn_key.clone(),
            end,
            run_ms,
        });
        if folded {
            // 折叠只收过程组:回复正文照旧平铺(最终答复与中途叙述都在),
            // 收口节点自己交代结局
            for (k, node) in nodes.iter().enumerate().take(seg_end).skip(proc_start) {
                match node {
                    ChatNode::TurnTail { .. } | ChatNode::Notice { .. } => {
                        slots.push(RowSlot::Node {
                            ix: k,
                            part: NodePart::Full,
                        })
                    }
                    ChatNode::Assistant { text, .. } if !text.is_empty() => {
                        slots.push(RowSlot::Node {
                            ix: k,
                            part: NodePart::Body,
                        })
                    }
                    _ => {}
                }
            }
            continue;
        }
        push_runs(
            nodes,
            proc_start,
            seg_end,
            &turn_key,
            true,
            open_groups,
            &mut slots,
        );
    }
    slots
}

/// 段内过程运行切组 + 回复正文平铺(见 [`build_row_slots`])。
///
/// 运行被回复正文切开时**已收口**(组头走分类并词);段末仍在跑的运行
/// 才继承段的收口态——直播段里它仍是「正在X · 详情」。
fn push_runs(
    nodes: &[ChatNode],
    start: usize,
    end: usize,
    turn_key: &str,
    segment_closed: bool,
    open_groups: &std::collections::HashSet<String>,
    slots: &mut Vec<RowSlot>,
) {
    let mut run: Option<(usize, usize)> = None;
    let flush = |run: &mut Option<(usize, usize)>, closed: bool, slots: &mut Vec<RowSlot>| {
        if let Some((first, last)) = run.take() {
            let key = format!("g:{first}");
            slots.push(RowSlot::Group {
                open: open_groups.contains(&key),
                key,
                turn_key: turn_key.to_string(),
                first,
                last,
                closed,
            });
        }
    };
    for (k, node) in nodes.iter().enumerate().take(end).skip(start) {
        if is_process_node(node) {
            run = Some(match run {
                Some((first, _)) => (first, k),
                None => (k, k),
            });
            continue;
        }
        // 带正文的助手步:思考行归前一组,正文切开组
        let split = matches!(
            node,
            ChatNode::Assistant { text, reasoning, .. }
                if !text.is_empty() && !reasoning.is_empty()
        );
        if split {
            run = Some(match run {
                Some((first, _)) => (first, k),
                None => (k, k),
            });
        }
        // 回复正文切开运行 = 该运行已收口
        flush(&mut run, true, slots);
        slots.push(RowSlot::Node {
            ix: k,
            part: if split {
                NodePart::Body
            } else {
                NodePart::Full
            },
        });
    }
    flush(&mut run, segment_closed, slots);
}

/// 组内活动的分类计数(按调用数降序、同数按首现——组头文案口径;
/// 只数工具,思考不是一类活动)
pub fn group_categories(nodes: &[ChatNode], first: usize, last: usize) -> Vec<ProcessActivity> {
    let mut order: Vec<ProcessActivity> = Vec::new();
    let mut counts: std::collections::HashMap<ProcessActivity, usize> =
        std::collections::HashMap::new();
    for n in nodes.get(first..=last).into_iter().flatten() {
        let ChatNode::Tool { name, .. } = n else {
            continue;
        };
        let activity = activity_of(name);
        let slot = counts.entry(activity).or_insert(0);
        if *slot == 0 {
            order.push(activity);
        }
        *slot += 1;
    }
    order.sort_by_key(|a| std::cmp::Reverse(counts.get(a).copied().unwrap_or(0)));
    order
}

/// 收口组头文案:按并词规则拼前三个分类。
///
/// - 空 → 「已完成分析」(只有思考)
/// - 一个 → 该分类
/// - 两个 → `%{first}并%{second}`;两者同以「已」开头时第二项去掉
///   前缀并把首字母小写(中文无变化),避免「已…并已…」
/// - 三个以上 → 逗号连接(后续项仅首字母小写,前缀保留),超出
///   三个以「等」收尾
pub fn process_title(categories: &[ProcessActivity]) -> String {
    let label = |a: ProcessActivity| match a {
        ProcessActivity::Thinking => t!("chat.step_done_thinking").to_string(),
        ProcessActivity::Read => t!("chat.step_done_read").to_string(),
        ProcessActivity::ReadImage => t!("chat.step_done_read_image").to_string(),
        ProcessActivity::Write => t!("chat.step_done_write").to_string(),
        ProcessActivity::Edit => t!("chat.step_done_edit").to_string(),
        ProcessActivity::Search => t!("chat.step_done_search").to_string(),
        ProcessActivity::Commands => t!("chat.step_done_commands").to_string(),
        ProcessActivity::Code => t!("chat.step_done_code").to_string(),
        ProcessActivity::WebSearch => t!("chat.step_done_web_search").to_string(),
        ProcessActivity::WebFetch => t!("chat.step_done_web_fetch").to_string(),
        ProcessActivity::Subagents => t!("chat.step_done_subagents").to_string(),
        ProcessActivity::Plan => t!("chat.step_done_plan").to_string(),
        ProcessActivity::Questions => t!("chat.step_done_questions").to_string(),
        ProcessActivity::Tools => t!("chat.step_done_tools").to_string(),
    };
    let continuation = |s: &str| {
        let mut chars = s.chars();
        match chars.next() {
            Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    };
    let labels: Vec<String> = categories.iter().map(|a| label(*a)).collect();
    let Some(first) = labels.first() else {
        return t!("chat.step_done_thinking").to_string();
    };
    let Some(second) = labels.get(1) else {
        return first.clone();
    };
    if labels.len() == 2 {
        let prefix = t!("chat.step_done_shared_prefix").to_string();
        let shared = !prefix.is_empty()
            && first.starts_with(prefix.as_str())
            && second.starts_with(prefix.as_str());
        let second = if shared {
            continuation(&second[prefix.len()..])
        } else {
            second.clone()
        };
        return t!(
            "chat.step_done_join_two",
            first = first.as_str(),
            second = second.as_str()
        )
        .to_string();
    }
    let title = std::iter::once(first.clone())
        .chain(labels.iter().skip(1).map(|l| continuation(l)))
        .collect::<Vec<_>>()
        .join(t!("chat.step_done_comma").as_ref());
    if categories.len() > 3 {
        t!("chat.step_done_more", title = title.as_str()).to_string()
    } else {
        title
    }
}

// ---- 导航轨锚点(读取层派生)----

/// 锚点类别(轨上点的语义标签)
/// 导航轨锚点:一个用户消息轮次(轨上一个点)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavAnchor {
    /// 行槽下标(点击跳转目标;当前位置高亮也按它比较)。None = 轮次
    /// **尚未加载进列表**(全量索引里有、聊天列尾窗外)——点击 = 向前
    /// 分页覆盖该轮后自动跳转。
    pub slot_ix: Option<usize>,
    /// 用户节点稳定 key(user:<seq>)
    pub key: String,
    /// hover 卡标题:消息首行单行化截断(粗体)
    pub title: String,
    /// hover 卡正文预览:次行起单行化 ~240 字(无次行则为空)
    pub preview: String,
}

/// 全量锚点派生:已加载锚点来自行槽(nav_anchors),未加载锚点来自
/// anchor_index(全量轮次索引,key 不在已投影 nodes 中的部分,排在
/// 已加载之前——seq 更小)。合并序 = seq 升序。
pub fn nav_anchors_full(
    slots: &[RowSlot],
    nodes: &[ChatNode],
    anchor_index: &[(u64, String)],
) -> Vec<NavAnchor> {
    let loaded = nav_anchors(slots, nodes);
    let loaded_keys: std::collections::HashSet<&str> =
        loaded.iter().map(|a| a.key.as_str()).collect();
    // 未加载:key 不在已加载集合(全量索引 seq 与投影 key 的 user:<seq>
    // 对应);title 取索引摘要
    let unloaded: Vec<NavAnchor> = anchor_index
        .iter()
        .filter(|(seq, _)| {
            let key = format!("user:{seq}");
            !loaded_keys.contains(key.as_str())
        })
        .map(|(seq, title)| NavAnchor {
            slot_ix: None,
            key: format!("user:{seq}"),
            title: title.clone(),
            preview: String::new(),
        })
        .collect();
    let mut out = unloaded;
    out.extend(loaded);
    out
}

fn first_and_rest(text: &str) -> (String, String) {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let title = lines.next().unwrap_or_default();
    let rest: Vec<&str> = lines.collect();
    (one_line(title, 48), one_line(&rest.join(" "), 240))
}

/// 行槽 → 导航锚点(纯函数)。**锚点 = 用户消息(轮次开始)**——导航的
/// 语义就是在轮次之间跳转,其余(答复/组行/收尾/通告)一概不是锚点。
/// 视口顶 → 当前轮锚的序号(anchors 中最近一个行槽 ≤ top 的**已加载**
/// 锚;未加载锚 slot_ix=None 永不命中)。导航轨当前位置标记的权威口径
/// ——paint 相期逐帧调用(读实时滚动位),与元素渲染无关,滚动零延迟
/// 跟手;事件回调口径(先于布局 settle)不可与之混用,否则两套判断在
/// 轮次边界互相打架 = 高亮闪烁
pub fn current_nav_ix(anchor_slots: &[Option<usize>], top: usize) -> Option<usize> {
    anchor_slots
        .iter()
        .enumerate()
        .rev()
        .find(|(_, slot)| slot.is_some_and(|ix| ix <= top))
        .map(|(i, _)| i)
}

/// [`current_nav_ix`] 的标记渲染形态(常亮不灭):视口顶落在已加载
/// 首锚**之上**时(历史分页窗口边界切在轮中段——正在看的是更早轮
/// 的尾部,其锚未加载),回落到已加载首锚的前一个锚,而非列表首锚
/// (全量加载时代两者恰好同一;窗口化后回落首锚 = 标记瞬跳到
/// 未加载区顶部)。全未加载兜底 0
pub fn current_nav_ix_clamped(anchor_slots: &[Option<usize>], top: usize) -> usize {
    match current_nav_ix(anchor_slots, top) {
        Some(i) => i,
        None => anchor_slots
            .iter()
            .position(|s| s.is_some())
            .map(|first| first.saturating_sub(1))
            .unwrap_or(0),
    }
}

pub fn nav_anchors(slots: &[RowSlot], nodes: &[ChatNode]) -> Vec<NavAnchor> {
    let mut out = Vec::new();
    for (slot_ix, slot) in slots.iter().enumerate() {
        let RowSlot::Node { ix: n, .. } = slot else {
            continue;
        };
        let Some(ChatNode::User { key, text, .. }) = nodes.get(*n) else {
            continue;
        };
        let (title, preview) = first_and_rest(text);
        out.push(NavAnchor {
            slot_ix: Some(slot_ix),
            key: key.clone(),
            title,
            preview,
        });
    }
    out
}

/// 流式节点 key:a:<turn>:<step>
fn stream_key(data: &Value) -> String {
    format!("a:{}:{}", data["turn"], data["step"])
}

/// content 块数组 → 拼接 text 块文本
fn content_text(content: &Value) -> String {
    content
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"].as_str() == Some("text"))
                .map(|b| b["text"].as_str().unwrap_or_default().to_string())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

/// 内容里的 image 块(attachment 引用数组;纯字符串 = 空)
fn image_blocks(content: &Value) -> Vec<Value> {
    content
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"].as_str() == Some("image"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// 内容里的 file 块(attachment 引用数组;纯字符串 = 空)
fn file_blocks(content: &Value) -> Vec<Value> {
    content
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"].as_str() == Some("file"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// todo_write 行摘要:解析**该次调用自己的 arguments**,
/// 非全局当前态 —— 每行反映本次写入的列表。text 可截断,
/// extra(并行进行中额外数)不可 —— 窄行也不剪掉「还有几条在跑」。
/// 坏 JSON / 非对象根 / todos 非数组 / 元素非对象 → None(回落通用摘要)
pub(crate) struct TodoRowSummary {
    /// `{done}/{total} 已完成`(+ 首个进行中文本)
    pub text: String,
    /// 进行中条目超出首条的数量(0 = 无额外)
    pub extra: usize,
}

pub(crate) fn todo_row_summary(arguments: &str) -> Option<TodoRowSummary> {
    let parsed: Value = serde_json::from_str(arguments).ok()?;
    if !parsed.is_object() {
        return None;
    }
    let todos = parsed["todos"].as_array()?;
    if !todos.iter().all(|t| t.is_object()) {
        return None;
    }
    let done = todos.iter().filter(|t| t["status"] == "completed").count();
    let actives: Vec<&str> = todos
        .iter()
        .filter(|t| t["status"] == "in_progress")
        .filter_map(|t| t["content"].as_str())
        .collect();
    let mut text = t!("chat.todo_done", done = done, total = todos.len()).into_owned();
    // 首个进行中文本可用(非空白)才挂名 + 计额外数
    let mut extra = 0;
    if let Some(first) = actives.first().filter(|c| !c.trim().is_empty()) {
        text.push_str(&format!(" · {}", one_line(first, 60)));
        extra = actives.len() - 1;
    }
    Some(TodoRowSummary { text, extra })
}

/// 单行化 + 字符级截断
fn one_line(s: &str, max: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, max)
}

/// 工作区根前缀剥离(显示面):绝对路径落在根内 → 相对形,其余原样
/// (折叠行摘要与卡横幅 path 共用)
pub(crate) fn relativize(root: Option<&str>, text: &str) -> String {
    let Some(root) = root
        .map(|r| r.trim_end_matches('/'))
        .filter(|r| !r.is_empty())
    else {
        return text.to_string();
    };
    for sep in [format!("{root}/"), format!("{root}\\")] {
        if let Some(rest) = text.strip_prefix(&sep) {
            return rest.to_string();
        }
    }
    text.to_string()
}

/// 字符级截断(中文安全)
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests;

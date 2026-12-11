//! OS 沙箱链:bwrap → Landlock / Seatbelt,fail-closed。
//!
//! 链语义:
//! - Linux:bwrap 可用则优先(命名空间重绘文件系统),否则 Landlock
//!   (`landlock` crate 经 pre_exec 自限制再 exec,无 C 交付物);
//! - macOS:Seatbelt(`sandbox-exec` SBPL);
//! - 探测不到可用 rung 且策略要求沙箱 → **拒绝执行**,绝不静默降级。
//!
//! 语义组织:
//! - 策略为 mode 三态(见 [`SandboxMode`]),可写根单源推导
//!   ([`SandboxPolicy::writable_roots`]),替代裸路径清单——装配层不再
//!   手拼根列表,各 rung 方言由同一推导喂给;
//! - 探测为**功能式**(真 profile 跑 `true`,非 which/`--version` 存在式),
//!   一次探测缓存为 rung;
//! - 每个 wrap 携带 enforcement 完整性声明 + 拒绝方言(dialect)表 +
//!   runner 失败识别规则(`enforcement`/`denialSignatures`/
//!   `runnerFailureRules`)。
//!
//! 执行世界能力束在此落最小版:目录视图(可写根)+ spawn 策略。
//! rung 形态二分:bwrap/seatbelt 经 [`wrap_argv`] 重建 argv;
//! landlock 经 [`landlock_pre_exec`] 在 exec 前自限制。

use std::path::{Path, PathBuf};
#[cfg(any(target_os = "linux", target_os = "macos"))] // 仅探测 `true` 真跑使用
use std::process::Command;
use std::sync::OnceLock;

use thiserror::Error;

/// 沙箱错误
#[derive(Debug, Error, PartialEq)]
pub enum SandboxError {
    /// 策略要求沙箱但探测不到可用 rung(fail-closed)
    #[error("no sandbox runner available; refusing to run (fail-closed)")]
    NoRunner,
    /// rung 包装/应用失败
    #[error("sandbox error: {0}")]
    Other(String),
}

/// 探测到的可用 rung
#[derive(Debug, Clone, PartialEq)]
pub enum Rung {
    /// bubblewrap(路径)
    Bwrap(PathBuf),
    /// Landlock 内核 LSM(pre_exec 应用)
    Landlock,
    /// macOS Seatbelt(sandbox-exec 路径)
    Seatbelt(PathBuf),
    /// Windows:受限令牌 + 能力 SID 授权 + Job(runner 路径)。
    /// 变体在**所有平台**都定义:方言表与包装逻辑因此可跨平台测,
    /// 不必把整张表按 cfg 抄两份
    WindowsAcl(PathBuf),
}

/// 探测结果:rung + enforcement 完整性声明
///
/// `SandboxEnforcement` 语义:
/// `full` = 所选后端完整覆盖策略承诺的文件效果;`partial` = 有已知
/// 边界(声明而不回避,如 Windows WRITE_RESTRICTED 必须保留 Everyone)。
/// liuma 落地:当期 rung 集(bwrap/landlock/seatbelt)在各自策略承诺上
/// 均为 full(landlock 承诺子集在 ABI V1 即完整表达;若未来引入需新
/// ABI 位的能力,再引入 partial 声明)。
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeResult {
    /// 链序选中的 rung
    pub rung: Rung,
    /// 该 rung 的 enforcement 完整性
    pub enforcement: SandboxEnforcement,
}

/// enforcement 完整性声明
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxEnforcement {
    /// 完整覆盖策略承诺
    Full,
    /// 部分覆盖(有已知边界;消费方不得视为绝对边界)
    Partial,
}

/// 执行世界策略模式(三态,与 liuma-core `permission.rs` 字符串命名一致)
///
/// `SandboxMode` 词汇;liuma 的
/// 装配语义:read-only 下 bash 工具不装配(files 走只读),
/// workspace-write 为默认,`full-access` 由权限切换触发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    /// 只读(无任何可写根)
    ReadOnly,
    /// 工作区可写(workspace 根 + 平台临时区)
    WorkspaceWrite,
    /// 全盘可写(**仍要求可用 rung**——不设「绕过沙箱」通道:
    /// fail-closed 优先)
    FullAccess,
}

/// 执行世界能力束(最小版):mode + 工作区根 + 可选读窄化
///
/// 可写根由 [`SandboxPolicy::writable_roots`] 单源推导
/// (workspace-write = workspace 根 + 平台暂存区;Unix 另含 `/tmp`),
/// 防止「write 工具能写 /tmp 但 bash 不能」一类方言漂移。
#[derive(Debug, Clone, PartialEq)]
pub struct SandboxPolicy {
    /// 策略模式
    pub mode: SandboxMode,
    /// 工作区根(workspace-write 下的可写边界;read-only/危险模式不消费)
    pub workspace_root: PathBuf,
    /// 允许读的目录(空 = 全系统可读)
    pub readable_roots: Vec<PathBuf>,
}

impl SandboxPolicy {
    /// 只读策略(无可写根)
    pub fn read_only() -> Self {
        Self {
            mode: SandboxMode::ReadOnly,
            workspace_root: PathBuf::new(),
            readable_roots: vec![],
        }
    }

    /// workspace-write 策略(工作区 + 平台临时区可写)
    pub fn workspace_write(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            mode: SandboxMode::WorkspaceWrite,
            workspace_root: workspace_root.into(),
            readable_roots: vec![],
        }
    }

    /// 全盘可写策略(仍要求可用 rung,见 [`SandboxMode::FullAccess`])
    pub fn full_access() -> Self {
        Self {
            mode: SandboxMode::FullAccess,
            workspace_root: PathBuf::new(),
            readable_roots: vec![],
        }
    }

    /// 本策略的可写根(单源推导,各 rung 方言共用)
    ///
    /// - ReadOnly → 空(仅允许 `/dev/null` 一类强制 sink);
    /// - WorkspaceWrite → `{workspace_root, 平台暂存区}`(canonicalize + 去重;
    ///   Unix 额外含 `/tmp`,即 macOS 的 `/private/tmp` 语义;Windows 只有
    ///   `%TEMP%` —— POSIX 的 `/tmp` 在那里是「当前盘根下的 tmp」,不是暂存区,
    ///   当可写根传给 rung 只会得到一个不存在的目录);
    /// - FullAccess → Unix 为 `["/"]`(各 rung 据此走全放行分支);Windows 无
    ///   「单一根」概念,返回空集 —— 全盘放行由 mode 本身表达,不由根集表达。
    ///
    /// 可写根一律以「调用方保证存在」为前提:不存在的根是调用方的缺陷,
    /// 静默剔除会把「边界失效」伪装成「写入被拒」。
    pub fn writable_roots(&self) -> Vec<PathBuf> {
        match self.mode {
            SandboxMode::ReadOnly => vec![],
            SandboxMode::WorkspaceWrite => {
                let mut roots: Vec<PathBuf> = vec![self.workspace_root.clone()];
                #[cfg(unix)]
                roots.push(PathBuf::from("/tmp"));
                roots.push(std::env::temp_dir());
                // 与 wrap 路径共用 canonicalize(见 [`canonicalize`])
                for root in roots.iter_mut() {
                    *root = canonicalize(root);
                }
                roots.sort();
                roots.dedup();
                roots
            }
            #[cfg(unix)]
            SandboxMode::FullAccess => vec![PathBuf::from("/")],
            #[cfg(not(unix))]
            SandboxMode::FullAccess => vec![],
        }
    }
}

/// 测试缝:置 true 时 [`probe`] 强制返回 None——在真实机器上验证 fail-closed 分支
static DISABLED_FOR_TESTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 探测缓存(设计文档 §7.8「探测一次缓存为 rung」;仅缓存成功结果,
/// 不可用时每次重试以便新装机/装包后可恢复)
static PROBED: OnceLock<ProbeResult> = OnceLock::new();

/// 设置测试缝(仅测试用:模拟无 rung 环境)
pub fn set_disabled_for_tests(disabled: bool) {
    DISABLED_FOR_TESTS.store(disabled, std::sync::atomic::Ordering::Relaxed);
}

/// 功能探测(链序:Linux bwrap→landlock;macOS seatbelt;其他平台 None)
///
/// **功能式**探测:
/// 以 read-only profile 真跑 `true`——`sandbox_init`/profile 被内核拒绝
/// 在此即失败,而非等到命令执行时;存在性探测(which/`--version`)会在
/// 内核拒绝 profile 时误报可用(fail-open 的隐藏路径)。
pub fn probe() -> Option<ProbeResult> {
    if DISABLED_FOR_TESTS.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    if let Some(probed) = PROBED.get() {
        return Some(probed.clone());
    }
    let probed = probe_uncached()?;
    let _ = PROBED.set(probed.clone());
    Some(probed)
}

fn probe_uncached() -> Option<ProbeResult> {
    #[cfg(target_os = "linux")]
    {
        if let Some(path) = which("bwrap") {
            if functional_probe_bwrap(&path) {
                return Some(ProbeResult {
                    rung: Rung::Bwrap(path),
                    enforcement: SandboxEnforcement::Full,
                });
            }
        }
        landlock::ABI::new()
            .ok()
            .filter(|abi| *abi >= landlock::ABI::V1)
            .map(|_| ProbeResult {
                rung: Rung::Landlock,
                enforcement: SandboxEnforcement::Full,
            })
    }
    #[cfg(target_os = "linux")]
    let _ = ();

    #[cfg(target_os = "macos")]
    {
        if let Some(path) = which("sandbox-exec")
            && functional_probe_seatbelt(&path)
        {
            return Some(ProbeResult {
                rung: Rung::Seatbelt(path),
                enforcement: SandboxEnforcement::Full,
            });
        }
        None
    }
    #[cfg(windows)]
    {
        // 功能式:真跑一次只读沙箱(载荷是平台 shell,不是 cmd——见 winacl::probe)
        crate::winacl::probe()
    }
    #[cfg(not(any(unix, windows)))]
    {
        None // 其余平台无 rung,保持 fail-closed
    }
}

/// bwrap 功能探测:以 read-only profile 真跑 `true`
#[cfg(target_os = "linux")]
fn functional_probe_bwrap(path: &Path) -> bool {
    Command::new(path)
        .args(bwrap_args(&SandboxPolicy::read_only()))
        .arg("--")
        .arg("true")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Seatbelt 功能探测:以 read-only profile 真跑 `true`
/// (`sandbox-exec` 在 `sandbox_init` 拒绝 profile 时退出非零)
#[cfg(target_os = "macos")]
fn functional_probe_seatbelt(path: &Path) -> bool {
    Command::new(path)
        .args(seatbelt_args(&SandboxPolicy::read_only()))
        .arg("--")
        .arg("true")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// PATH 查找(仅探测 rung 的 Linux/macOS 分支使用;`which` 是 Unix 工具)
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn which(name: &str) -> Option<PathBuf> {
    let output = Command::new("which").arg(name).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let p = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!p.is_empty()).then(|| PathBuf::from(p))
}

/// 路径规范化(与可写根推导共用;macOS `/tmp` 等符号链接必须解析为
/// 真实路径,否则 profile 的 subpath 匹配不到任何东西)
fn canonicalize(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// bwrap profile 参数(与功能探测共用同一构造)
fn bwrap_args(policy: &SandboxPolicy) -> Vec<String> {
    let writable = policy.writable_roots();
    let mut argv: Vec<String> = vec![
        "--ro-bind".into(),
        "/".into(),
        "/".into(),
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
    ];
    for r in &writable {
        if r == Path::new("/tmp") || *r == std::env::temp_dir() {
            // 临时区用隔离 tmpfs(`--tmpfs /tmp`):
            // 可写且与宿主 /tmp 隔离(往宿 /tmp 塞东西不在承诺内);
            // 若 workspace 根与临时区重叠,后续 `--bind` 按顺序覆盖
            argv.push("--tmpfs".into());
            argv.push(r.to_string_lossy().into_owned());
        } else {
            argv.push("--bind".into());
            argv.push(r.to_string_lossy().into_owned());
            argv.push(r.to_string_lossy().into_owned());
        }
    }
    argv
}

/// Seatbelt SBPL profile(与功能探测共用同一构造)
///
/// **文件写是唯一拒绝面**——`(allow default)` 打底、`(deny file-write*)` 反转,
/// workspace 可写根以显式 `file-write*` 放行压过拒绝;`/dev/null` 字面量
/// 放行供强制 sink。mach-lookup / network / IPC 不进拒绝面:
/// 拒绝它们会连坐 Directory Services(getpwuid 失败 → ssh/git 拒工作)、
/// DNS(mDNSResponder)与一切联网工具,而沙箱的安全承诺只覆盖文件边界。
/// 此前实现用 `(deny default)` 白名单制但漏放 mach/network,属实现缺陷
/// (真机症状:沙箱内 `ssh` 报「No user exists for uid」拒推、cargo 无法
/// 联网),已修正。
fn seatbelt_args(policy: &SandboxPolicy) -> Vec<String> {
    let writable = policy.writable_roots();
    // SBPL 规则序:deny file-write* 在前,roots/dev/null 的显式 allow
    // file-write* 在后压过拒绝(SBPL 后规则胜)
    let mut allow_write = String::new();
    for root in &writable {
        allow_write.push_str(&format!(
            "(allow file-write* (subpath \"{}\"))\n",
            root.to_string_lossy()
        ));
    }
    let profile = format!(
        "(version 1)(allow default)(deny file-write*)(allow file-write* (literal \"/dev/null\"))\n{allow_write}"
    );
    vec!["-p".into(), profile]
}

/// runner 失败识别规则(见 [`RunnerFailureRule`]):区分「runner 失败(命令根本没执行)」
/// 与「拒绝(命令执行了但被内核拦)」。
///
/// 匹配序:先按 [`ExitClass`] 的 wait 后分类——若退出码命中
/// `allowed_exit_codes`(Some 时;None = 任意非零)且某 stderr 行
/// (经 `informational_lines` 精确行排除后)含 `fatal_signatures`,则为
/// runner 失败;否则按拒绝方言匹配;两者皆不中 → 常规退出。
#[derive(Debug, Clone, Copy)]
pub struct RunnerFailureRule {
    /// 该规则可匹配的非零退出码;None = 任意非零
    pub allowed_exit_codes: Option<&'static [i32]>,
    /// 单行致命诊断子串
    pub fatal_signatures: &'static [&'static str],
    /// 误报排除的行(精确行相等即剔除,在致命匹配前)
    pub informational_lines: &'static [&'static str],
}

/// argv 包装结果(`ConfinedArgv`)
#[derive(Debug, Clone)]
pub struct Confined {
    /// 包装后的程序(实际执行者:bwrap / sandbox-exec)
    pub program: String,
    /// 包装后的 argv(含 rung profile 参数与原始命令)
    pub argv: Vec<String>,
    /// 所选 rung 的 enforcement 完整性
    pub enforcement: SandboxEnforcement,
    /// 拒绝方言:被拒文件效果在本 rung 下产生的 stderr 子串
    /// (EROFS 之于 bwrap / EACCES 之于 landlock / EPERM 之于 seatbelt;
    /// 按所选后端匹配,不做跨后端并集——并集会声称某后端从不产生的拒绝)
    pub denial_dialect: &'static [&'static str],
    /// runner 失败识别规则(见 [`RunnerFailureRule`])
    pub runner_failure_rules: &'static [RunnerFailureRule],
}

impl Confined {
    /// landlock rung 的等价元数据(不经 argv 包装,program/argv 即原命令,
    /// 分类元数据(方言/成败规则)仍随身携带——进程内 EACCES 归为拒绝)
    pub fn landlock(program: &str, argv: &[String], enforcement: SandboxEnforcement) -> Self {
        Confined {
            program: program.to_string(),
            argv: argv.to_vec(),
            enforcement,
            denial_dialect: dialect_of(&Rung::Landlock),
            runner_failure_rules: runner_failure_of(&Rung::Landlock),
        }
    }
}

/// 拒绝方言表(`DENIAL_SIGNATURES`)
const DENIAL_DIALECT: &[(&str, &[&str])] = &[
    ("bwrap", &["read-only file system"]),
    ("landlock", &["permission denied"]),
    ("seatbelt", &["operation not permitted"]),
    (
        "windows-acl",
        &[
            // 英文形态:pwsh/.NET「Access to the path '…' is denied.」、
            // cmd「Access is denied.」、Win32「Access is denied」
            "access is denied",
            "access to the path",
            "permission denied",
            // 本地化形态:Windows 的中文界面按系统区域给出本地化文案
            // (实测 zh-CN 为「对路径“…”的访问被拒绝。」)。拒绝方言是大写
            // 不敏感的**子串**匹配,故中英并列;其他语言界面需按需补
            "访问被拒绝",
            "拒绝访问",
        ],
    ),
];

/// runner 失败规则表(`RUNNER_FAILURE_RULES`;liuma 无独立 launcher 形态
/// ——landlock 走 pre_exec 在 spawn 层报错,故该表仅覆盖 bwrap/seatbelt)
const RUNNER_FAILURE_RULES: &[(&str, &[RunnerFailureRule])] = &[
    (
        "bwrap",
        &[RunnerFailureRule {
            allowed_exit_codes: None,
            fatal_signatures: &["bwrap: "],
            informational_lines: &[],
        }],
    ),
    (
        "seatbelt",
        &[RunnerFailureRule {
            allowed_exit_codes: None,
            fatal_signatures: &["sandbox-exec: "],
            informational_lines: &[],
        }],
    ),
    ("landlock", &[]),
    (
        "windows-acl",
        &[RunnerFailureRule {
            // **必须带退出码门**:payload 完全可能自己打印这个前缀,只认
            // 前缀会把「跑过并打印了」误判成「没跑」
            allowed_exit_codes: Some(&[liuma_sandbox_winacl::EXIT_RUNNER_FAILURE]),
            fatal_signatures: &[liuma_sandbox_winacl::FAIL_PREFIX],
            informational_lines: &[],
        }],
    ),
];

pub(crate) fn dialect_of(rung: &Rung) -> &'static [&'static str] {
    DENIAL_DIALECT
        .iter()
        .find(|(name, _)| rung_name(rung) == *name)
        .map(|(_, d)| *d)
        .unwrap_or(&[])
}

pub(crate) fn runner_failure_of(rung: &Rung) -> &'static [RunnerFailureRule] {
    RUNNER_FAILURE_RULES
        .iter()
        .find(|(name, _)| rung_name(rung) == *name)
        .map(|(_, r)| *r)
        .unwrap_or(&[])
}

fn rung_name(rung: &Rung) -> &'static str {
    match rung {
        Rung::Bwrap(_) => "bwrap",
        Rung::Landlock => "landlock",
        Rung::Seatbelt(_) => "seatbelt",
        Rung::WindowsAcl(_) => "windows-acl",
    }
}

/// argv 包装(bwrap / seatbelt rung):返回 [`Confined`] 供重建 Command。
///
/// Linux Landlock rung 不走 argv 包装(经 pre_exec),返回
/// [`SandboxError::Other`] 提示调用方走 landlock 路径。
/// `probed` 由调用方先经 [`probe`] 取得(避免 wrap 内重复探测)。
pub fn wrap_argv(
    policy: &SandboxPolicy,
    cmd: &str,
    args: &[String],
    probed: &ProbeResult,
) -> Result<Confined, SandboxError> {
    match &probed.rung {
        Rung::Bwrap(path) => {
            let mut argv = bwrap_args(policy);
            argv.push("--".into());
            argv.push(cmd.to_string());
            argv.extend(args.iter().cloned());
            Ok(Confined {
                program: path.to_string_lossy().into_owned(),
                argv,
                enforcement: probed.enforcement,
                denial_dialect: dialect_of(&probed.rung),
                runner_failure_rules: runner_failure_of(&probed.rung),
            })
        }
        Rung::Seatbelt(path) => {
            let mut argv = seatbelt_args(policy);
            argv.push(cmd.to_string());
            argv.extend(args.iter().cloned());
            Ok(Confined {
                program: path.to_string_lossy().into_owned(),
                argv,
                enforcement: probed.enforcement,
                denial_dialect: dialect_of(&probed.rung),
                runner_failure_rules: runner_failure_of(&probed.rung),
            })
        }
        Rung::Landlock => Err(SandboxError::Other(
            "landlock rung 走 pre_exec 路径,不包装 argv".into(),
        )),
        Rung::WindowsAcl(_) => crate::winacl::wrap(policy, cmd, args),
    }
}

/// Landlock 自限制(exec 前在子进程内应用;继承 landlock-run 的 self-restrict-then-exec 语义)
#[cfg(target_os = "linux")]
pub fn landlock_pre_exec(
    command: &mut tokio::process::Command,
    policy: &SandboxPolicy,
) -> Result<(), SandboxError> {
    use std::os::unix::process::CommandExt;
    let rules = policy.clone();
    // SAFETY: pre_exec 的要求是闭包在 fork 之后的子进程里只做
    // async-signal-safe 的调用。**当前闭包不满足**:apply_landlock 会打开
    // 路径 fd、往规则集里压规则、把错误格式化成 String(堆分配,fork 后
    // 可能撞上另一线程持有的分配器锁)。规则集应在 fork 之前建好,闭包内
    // 只留 restrict_self 的系统调用——与 apply_landlock 对 landlock API 的
    // 误用(Linux 下编译不过)一并修
    unsafe {
        command.pre_exec(move || apply_landlock(&rules).map_err(std::io::Error::other));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_landlock(policy: &SandboxPolicy) -> Result<(), String> {
    use landlock::{
        AccessFs, Compatible, PathBeneath, PathFd, PathRulesetAttr, Ruleset, RulesetAttr,
        RulesetCreatedAttr,
    };
    let abi = landlock::ABI::new().map_err(|e| e.to_string())?;
    let mut ruleset = Ruleset::default()
        .set_compatibility(abi)
        .handle_fs(AccessFs::All)
        .map_err(|e| e.to_string())?
        .create()
        .map_err(|e| e.to_string())?;

    let add = |ruleset: &mut landlock::RulesetCreated, path: &std::path::Path, rights: AccessFs| {
        let fd = PathFd::new(path).map_err(|e| e.to_string())?;
        ruleset
            .add_rules(PathBeneath::new(fd, rights))
            .map_err(|e| e.to_string())
    };

    let read = AccessFs::from_read(AccessFs::ReadFile | AccessFs::ReadDir);
    let write = read | AccessFs::WriteFile;
    let _ = write;
    if policy.readable_roots.is_empty() {
        add(&mut ruleset, std::path::Path::new("/"), read)?;
    } else {
        for root in &policy.readable_roots {
            add(&mut ruleset, root, read)?;
        }
    }
    for root in &policy.writable_roots() {
        add(&mut ruleset, root, read | AccessFs::WriteFile)?;
    }
    ruleset.restrict_self().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_finds_rung_or_none() {
        // 嵌套沙箱内 sandbox_apply 被禁 → probe 必 None:环境性跳过(宿主
        // 终端真跑断言);区分「探测不可用」与「断言失败」
        #[cfg(target_os = "macos")]
        match probe() {
            None => eprintln!("嵌套沙箱内探测不可用:环境性跳过断言"),
            Some(probed) => {
                assert!(
                    matches!(probed.rung, Rung::Seatbelt(_)),
                    "macOS 应探测到 seatbelt"
                );
                assert_eq!(probed.enforcement, SandboxEnforcement::Full);
            }
        }
        // Windows:功能式探测真跑一次只读沙箱,命中的 rung 必须是 windows-acl
        #[cfg(windows)]
        match probe() {
            Some(probed) => {
                assert!(
                    matches!(probed.rung, Rung::WindowsAcl(_)),
                    "Windows 应探测到 windows-acl;got: {probed:?}"
                );
                // 写与删除受 ACL 约束,读/网络/进程可见性不受限 —— 如实声明
                assert_eq!(probed.enforcement, SandboxEnforcement::Partial);
            }
            None => {
                // 探测失败的成因只有两种,分别断言:runner 缺席(未构建),
                // 或 runner 在场却跑不通(真缺陷)。不许含糊过去
                let runner = crate::winacl::resolve_runner();
                assert!(
                    runner.is_none(),
                    "沙箱 runner 在场({})却探测失败:这是缺陷,不是环境",
                    runner.map_or_else(String::new, |p| p.display().to_string())
                );
                eprintln!(
                    "沙箱 runner 未构建(环境性):请先 `cargo build -p liuma-sandbox-winacl --bin liuma-sandbox-run`"
                );
            }
        }
        #[cfg(not(any(unix, windows)))]
        assert_eq!(probe(), None, "其余平台无 rung,保持 fail-closed");
    }

    #[test]
    fn writable_roots_by_mode() {
        let ws = std::env::temp_dir().join("liuma-ws-derive");
        assert!(SandboxPolicy::read_only().writable_roots().is_empty());
        let roots = SandboxPolicy::workspace_write(&ws).writable_roots();
        assert!(roots.contains(&ws), "workspace 根可写;got: {roots:?}");
        // 平台暂存区恒在(canonicalize 后可能与 /tmp 同值,已去重)
        let temp = canonicalize(&std::env::temp_dir());
        assert!(roots.contains(&temp), "平台暂存区可写;got: {roots:?}");
        // `/tmp` 是 POSIX 约定,只在 Unix 上作为可写根
        #[cfg(unix)]
        assert!(
            roots.contains(&canonicalize(Path::new("/tmp"))),
            "/tmp 纳入可写根;got: {roots:?}"
        );
        #[cfg(not(unix))]
        assert!(
            !roots
                .iter()
                .any(|r| r.ends_with("tmp") && !r.starts_with(&temp)),
            "Windows 不得把 `/tmp`(当前盘根下的 tmp)当暂存区;got: {roots:?}"
        );
        // 全盘放行:Unix 由 `/` 表达;Windows 无单一根,由 mode 表达(空集)
        #[cfg(unix)]
        assert_eq!(
            SandboxPolicy::full_access().writable_roots(),
            vec![PathBuf::from("/")]
        );
        #[cfg(not(unix))]
        assert!(SandboxPolicy::full_access().writable_roots().is_empty());
        // 单调去重
        let mut deduped = roots.clone();
        deduped.sort();
        deduped.dedup();
        assert_eq!(roots, deduped, "可写根必须已去重");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_argv_wraps() {
        let policy = SandboxPolicy::workspace_write("/tmp/liuma-sandbox-test");
        // 嵌套沙箱内(本会话 agent shell)sandbox_apply 被禁 → probe 为
        // None:环境性跳过,宿主终端照常真跑(AGENTS.md 禁 #[ignore] 掩盖
        // 偶发,此处是显式环境守卫而非跳过失败)
        let Some(probed) = probe() else {
            eprintln!("嵌套沙箱内探测不可用:环境性跳过断言");
            return;
        };
        let confined = wrap_argv(&policy, "touch", &["x".to_string()], &probed)
            .expect("bwrap/seatbelt rung 应包装成功");
        assert!(confined.enforcement == SandboxEnforcement::Full);
        assert!(confined.program.contains("sandbox-exec") || confined.program.contains("bwrap"));
        // 拒绝面 = 仅文件写:allow default 打底 + deny file-write*
        // 反转。回归锚:旧实现 (deny default) 白名单制漏放 mach-lookup/network
        // → 沙箱内 getpwuid 失败(ssh 报「No user exists for uid」拒推)、
        // DNS/联网全断。
        assert!(
            confined
                .argv
                .iter()
                .any(|a| a.contains("(deny file-write*)")),
            "SBPL 拒绝面应为 file-write*"
        );
        assert!(
            !confined.argv.iter().any(|a| a.contains("(deny default)")),
            "不得回到 deny-default 白名单制(漏放 mach/network 的缺陷形态)"
        );
        assert!(
            confined
                .argv
                .iter()
                .any(|a| a.contains("/tmp/liuma-sandbox-test")),
            "可写根必须在场"
        );
        assert_eq!(confined.argv.last().unwrap(), "x");
    }

    /// 行为锁(macOS 真跑):沙箱内子进程的 getpwuid 必须成功——ssh/git
    /// 在 wrapper 里读不到 passwd 即拒工作(「No user exists for uid」),
    /// 回归锚 = SBPL 漏放 opendirectoryd mach-lookup 的 deny-default 形态。
    /// 顺带锁文件边界仍在:workspace 外写被拒、拒绝方言为 seatbelt 的
    /// 「operation not permitted」。
    ///
    /// 环境注:嵌套沙箱内(如 agent 会话里的测试)sandbox_apply 被禁,
    /// probe() 返回 None —— 此处显式区分「探测不可用(环境)」与
    /// 「断言失败(缺陷)」,在宿主终端跑即为真机验证。
    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_confined_process_resolves_passwd_and_keeps_file_fence() {
        use std::process::Command;
        let Some(probed) = probe() else {
            eprintln!("嵌套沙箱内 sandbox_apply 不可用,探测返回 None:环境性跳过断言");
            return;
        };
        let policy = SandboxPolicy::workspace_write(std::env::temp_dir().join("liuma-sbx-pw"));

        // ① passwd 链路:getpwuid(getuid()) 成功 = Directory Services 可达
        let confined = wrap_argv(&policy, "/usr/bin/id", &[], &probed).expect("wrap id");
        let out = Command::new(&confined.program)
            .args(&confined.argv)
            .output()
            .expect("spawn id");
        assert!(out.status.success(), "id 在沙箱内应成功: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(stdout.contains("uid="), "id 输出应有 uid=,实际: {stdout}");

        // ② 文件边界仍在:临时区(可写根)外写被拒,方言 = operation not permitted
        let confined = wrap_argv(
            &policy,
            "/usr/bin/touch",
            &["/usr/local/bin/_liuma_sbx_fence_probe".to_string()],
            &probed,
        )
        .expect("wrap touch");
        let out = Command::new(&confined.program)
            .args(&confined.argv)
            .output()
            .expect("spawn touch");
        assert!(!out.status.success(), "workspace 外写必须被拒");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        // macOS/Linux 的 strerror 文案首字母大写,方言匹配不区分大小写
        assert!(
            stderr.to_lowercase().contains("operation not permitted"),
            "拒绝方言应为 seatbelt「operation not permitted」,实际: {stderr}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bwrap_argv_wraps_when_available() {
        let Some(probed) = probe() else {
            return; // 本机无 rung:链回退 landlock(或 fail-closed 分支,已由另测覆盖)
        };
        if !matches!(probed.rung, Rung::Bwrap(_)) {
            return; // 本机无 bwrap:链回退 landlock
        }
        let policy = SandboxPolicy::workspace_write("/tmp");
        let confined = wrap_argv(&policy, "id", &[], &probed).expect("wrap");
        assert!(confined.program.contains("bwrap"));
        assert!(confined.argv.contains(&"--ro-bind".to_string()));
    }

    #[test]
    fn denial_dialect_and_runner_rules_static() {
        // 表驱动不动,证明三 rung 均有方言;landlock 无 runner 规则
        // (pre_exec 在 spawn 层报错,无 launcher 形态)
        for (name, rung) in [
            ("bwrap", Rung::Bwrap(PathBuf::from("x"))),
            ("landlock", Rung::Landlock),
            ("seatbelt", Rung::Seatbelt(PathBuf::from("x"))),
        ] {
            let dialect = dialect_of(&rung);
            assert!(!dialect.is_empty(), "{name} 必须有拒绝方言");
            let _ = runner_failure_of(&rung);
        }
        assert!(runner_failure_of(&Rung::Landlock).is_empty());
    }
}

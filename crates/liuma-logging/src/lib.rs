//! 结构化日志装配——**只给二进制入口用**。库代码只发 tracing 事件
//! (`warn!` / `error!` / …),不装 subscriber;进程里没有 subscriber 时事件
//! 被直接丢弃,所以每个可执行文件启动时都要先经过这里。
//!
//! - 过滤:`RUST_LOG`(`EnvFilter` 指令)。未设或写坏时回落
//!   [`DEFAULT_DIRECTIVE`];写坏的指令不静默吞掉——subscriber 装好后以
//!   `error!` 报出。空串是显式关闭,不回落。
//! - 输出:stderr。stdout 留给程序自身的输出与协议通道(`liuma` REPL、
//!   `serve` 的 JSON-RPC)。桌面端可另加按日滚动文件
//!   ([`init_with_daily_file`])。
//! - 进程里只能装一次:已经装过(测试、嵌入的宿主)时不覆盖、不报错。

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// `RUST_LOG` 未设或写坏时的回落指令
pub const DEFAULT_DIRECTIVE: &str = "info";

/// 按日滚动文件的保留份数(一天一份,即保留天数)
pub const KEEP_LOG_DAYS: usize = 7;

/// 由 `RUST_LOG` 的原文解析过滤器,返回 `(过滤器, 写坏的指令原文)`。
///
/// `spec` 为 `None`(变量未设)或指令无法解析时回落 [`DEFAULT_DIRECTIVE`];
/// 空串解析为「全关」且不算写坏——那是显式选择。
pub fn filter_from_spec(spec: Option<&str>) -> (EnvFilter, Option<String>) {
    let Some(spec) = spec else {
        return (EnvFilter::new(DEFAULT_DIRECTIVE), None);
    };
    match EnvFilter::try_new(spec) {
        Ok(filter) => (filter, None),
        Err(_) => (EnvFilter::new(DEFAULT_DIRECTIVE), Some(spec.to_string())),
    }
}

/// 装 stderr subscriber(进程内只装一次;已装过则保留先前的)
pub fn init() {
    let (filter, bad_spec) = current_filter();
    let subscriber = tracing_subscriber::registry().with(stderr_layer(&filter));
    let _ = subscriber.try_init();
    report_bad_spec(bad_spec);
}

/// 装 stderr + 按日滚动文件:`<dir>/<file_prefix>.<YYYY-MM-DD>`(日期取
/// UTC,滚动按 UTC 日界),至多保留 [`KEEP_LOG_DAYS`] 份。日志目录由本函数
/// 建;建不出来(只读家目录、权限不足……)不影响启动:退回只写 stderr,
/// 并报一条 `error!`。
///
/// 返回后台写线程的守卫,调用方须把它持有到进程结束——守卫被丢弃时写
/// 线程关停并冲刷缓冲;`process::exit` 不走析构,退出前要先 `drop` 它。
pub fn init_with_daily_file(dir: impl AsRef<Path>, file_prefix: &str) -> Option<WorkerGuard> {
    let dir = dir.as_ref();
    match daily_appender(dir, file_prefix) {
        Ok(file) => {
            let (writer, guard) = tracing_appender::non_blocking(file);
            let (filter, bad_spec) = current_filter();
            let subscriber = tracing_subscriber::registry()
                .with(stderr_layer(&filter))
                .with(
                    fmt::layer()
                        .with_writer(writer)
                        .with_ansi(false)
                        .with_filter(filter),
                );
            let _ = subscriber.try_init();
            report_bad_spec(bad_spec);
            Some(guard)
        }
        Err(e) => {
            init();
            tracing::error!(
                error = %e,
                dir = %dir.display(),
                "日志目录不可用,只写 stderr",
            );
            None
        }
    }
}

/// 按日滚动的文件 appender;日志目录缺席则先建。目录须先于 appender 存在:
/// appender 构造时就会扫目录清理旧日志,目录不在它会径往 stderr 报一行
fn daily_appender(
    dir: &Path,
    file_prefix: &str,
) -> std::io::Result<tracing_appender::rolling::RollingFileAppender> {
    std::fs::create_dir_all(dir)?;
    tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix(file_prefix)
        .max_log_files(KEEP_LOG_DAYS)
        .build(dir)
        .map_err(std::io::Error::other)
}

/// 当前进程的过滤器:`RUST_LOG` 经 [`filter_from_spec`]
fn current_filter() -> (EnvFilter, Option<String>) {
    filter_from_spec(std::env::var("RUST_LOG").ok().as_deref())
}

/// stderr 输出层(stdout 留给程序自身的输出)
fn stderr_layer(
    filter: &EnvFilter,
) -> impl tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync + 'static {
    fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(filter.clone())
}

/// 写坏的 `RUST_LOG` 指令:subscriber 已装好,报一条即不会被吞掉
fn report_bad_spec(bad_spec: Option<String>) {
    if let Some(spec) = bad_spec {
        tracing::error!(
            refused = %spec,
            default = DEFAULT_DIRECTIVE,
            "RUST_LOG 指令无法解析,已回落缺省级别",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::Level;
    use tracing_subscriber::fmt::MakeWriter as _;

    /// 只记「有事件到达」的层(挂在过滤器之下,放行即命中)
    #[derive(Default)]
    struct Arrived(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Arrived {
        fn on_event(&self, _: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// 该过滤器下 `level` 的事件是否放行:装一套 registry + 过滤器 + 到达
    /// 记录层,真发一条事件实测(不读过滤器的内部表示)
    fn enabled(filter: &EnvFilter, level: Level) -> bool {
        let hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let subscriber = tracing_subscriber::registry()
            .with(Arrived(hit.clone()))
            .with(filter.clone());
        tracing::subscriber::with_default(subscriber, || match level {
            Level::TRACE => tracing::trace!("probe"),
            Level::DEBUG => tracing::debug!("probe"),
            Level::INFO => tracing::info!("probe"),
            Level::WARN => tracing::warn!("probe"),
            Level::ERROR => tracing::error!("probe"),
        });
        hit.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[test]
    fn unset_spec_falls_back_to_default() {
        let (filter, bad_spec) = filter_from_spec(None);
        assert!(bad_spec.is_none(), "未设不算写坏");
        assert!(enabled(&filter, Level::INFO), "缺省放行 info");
        assert!(enabled(&filter, Level::WARN), "缺省放行 warn");
        assert!(!enabled(&filter, Level::DEBUG), "缺省拦下 debug");
    }

    #[test]
    fn explicit_spec_is_honored() {
        let (filter, bad_spec) = filter_from_spec(Some("warn"));
        assert!(bad_spec.is_none());
        assert!(enabled(&filter, Level::WARN));
        assert!(!enabled(&filter, Level::INFO), "显式 warn 应拦下 info");
    }

    #[test]
    fn empty_spec_is_off_not_a_fallback() {
        let (filter, bad_spec) = filter_from_spec(Some(""));
        assert!(bad_spec.is_none(), "空串是显式关闭,不算写坏");
        assert!(!enabled(&filter, Level::ERROR));
    }

    #[test]
    fn malformed_spec_falls_back_and_is_reported() {
        let (filter, bad_spec) = filter_from_spec(Some("liuma=not-a-level"));
        assert_eq!(
            bad_spec.as_deref(),
            Some("liuma=not-a-level"),
            "写坏的指令原文须回传"
        );
        assert!(enabled(&filter, Level::INFO), "写坏回落缺省:放行 info");
        assert!(!enabled(&filter, Level::DEBUG));
    }

    #[test]
    fn daily_appender_creates_missing_dir_and_prefixed_file() {
        // 两级都还不存在:目录由装配函数自己建(首运行的 `~/.liuma/logs`)
        let dir = std::env::temp_dir().join(format!(
            "liuma-logging-test-{}-{}/nested/logs",
            std::process::id(),
            line!()
        ));
        let root = dir.ancestors().nth(2).expect("临时根");
        let _ = std::fs::remove_dir_all(root);
        let appender = daily_appender(&dir, "liuma-test").expect("临时目录下应能建出滚动文件");
        {
            use std::io::Write as _;
            let mut file = appender.make_writer();
            file.write_all(b"probe line\n").expect("写入探针行");
        }
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("读日志目录")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let _ = std::fs::remove_dir_all(root);
        // 日期后缀不硬编码(跨零点的瞬间会变),只认前缀与「恰一份」
        assert!(
            names.len() == 1 && names[0].starts_with("liuma-test."),
            "应恰有一份 `liuma-test.<日期>` 文件,实际 {names:?}"
        );
    }
}

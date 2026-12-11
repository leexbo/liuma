//! 批 4 验收测量(feature `real-log` 门控,默认不编译):EventLog 打包双表示
//! 的堆常驻,连同两个对照——逐条信封镜像(批 4 之前的表示)与存储打包行。
//! 跑法:
//!   LIUMA_MEASURE_LOG=<session.jsonl> \
//!   cargo test -p liuma-app --features real-log --test packed_residency -- --nocapture
#![cfg(feature = "real-log")]

use liuma_session::EventLog;
use liuma_session::chunk_rows;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static LIVE: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: 计数分配器只把每次调用原样转交给 System 分配器,内存语义
// (对齐、尺寸、分配/释放配对)与之完全一致;LIVE 是宽松序的原子计数,
// 只用于观测,不影响返回给调用方的指针
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: l 是 GlobalAlloc 调用方给出的合法 Layout,原样转交
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            LIVE.fetch_add(l.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        // SAFETY: p 是先前经本分配器 alloc / realloc 得到且尚未释放的
        // 指针,l 与分配时一致(GlobalAlloc 契约),原样转交
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        // SAFETY: p 与 l 的配对同 dealloc;n 是调用方给出的新容量,
        // 原样转交
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            if n >= l.size() {
                LIVE.fetch_add(n - l.size(), Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(l.size() - n, Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static A: Counting = Counting;

#[test]
fn packed_residency() {
    let path = std::env::var("LIUMA_MEASURE_LOG")
        .unwrap_or_else(|_| panic!("本测量需要 LIUMA_MEASURE_LOG 指向本地 session.jsonl"));
    let text = std::fs::read_to_string(&path).expect("读日志");
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    // 基线在日志文本之后:文件缓冲不计入任何一段
    let base = LIVE.load(Ordering::Relaxed);

    // ① EventLog 双表示(打包行驻留)= 批 4 交付面
    let mut log = EventLog::new();
    for l in &lines {
        log.append(liuma_session::decode_envelope_str(l).expect("解码"))
            .expect("append");
    }
    let log_bytes = LIVE.load(Ordering::Relaxed) - base;

    // ② 展开镜像(Vec<EventEnvelope>)= 批 4 之前的逐条表示,对比基线
    let events: Vec<liuma_session::EventEnvelope> = log.iter().collect();
    let mirror_bytes = LIVE.load(Ordering::Relaxed) - base - log_bytes;

    // ③ 存储打包行(JsonlBackend 落盘形态)
    let records = chunk_rows::pack(&events);
    let record_bytes = LIVE.load(Ordering::Relaxed) - base - log_bytes - mirror_bytes;

    let mb = |n: usize| n as f64 / 1048576.0;
    eprintln!("[pm] 事件数 = {}", lines.len());
    eprintln!(
        "[pm] ① EventLog 打包双表示 = {:.1} MB(验收线 ≤60)",
        mb(log_bytes)
    );
    eprintln!(
        "[pm] ② 逐条信封镜像(批 4 前)= {:.1} MB → {:.1}×",
        mb(mirror_bytes),
        mirror_bytes as f64 / log_bytes as f64
    );
    eprintln!(
        "[pm] ③ 存储打包行 = {:.1} MB({} 条记录)",
        mb(record_bytes),
        records.len()
    );
    assert!(
        log_bytes <= 60 * 1048576,
        "EventLog 打包常驻 {:.1} MB 超验收线 60 MB",
        mb(log_bytes)
    );
}

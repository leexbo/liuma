//! 输入区:@ 补全与文件索引、附件 / 粘贴 / 拖放、斜杠与命令行、纯图消息

use super::support::*;
use super::*;

#[gpui_kit::test]
fn composer_enter_sends_end_to_end(cx: &mut TestAppContext) {
    send_roundtrip(cx, true, "hello from test", None);
}

/// 种子日志:turns 个完成轮(每轮 user/message + assistant/message 两个
/// surface 消息)。seq 连续(EventLog 守卫拒载跳号日志)。
fn seed_history_log(turns: usize) -> String {
    let mut out = String::new();
    let mut seq = 1u64;
    let mut line = |ty: &str, data: serde_json::Value, ignorable: bool| {
        out.push_str(&format!(
            "{{\"type\":\"{ty}\",\"seq\":{seq},\"time\":{},\"data\":{data},\"ignorable\":{ignorable}}}\n",
            seq as i64 * 1000
        ));
        seq += 1;
    };
    for i in 0..turns {
        line("turn/start", serde_json::json!({}), false);
        line("step/start", serde_json::json!({}), false);
        line(
            "user/message",
            serde_json::json!({ "content": format!("历史问题{i}"), "id": format!("seed-u-{i}") }),
            false,
        );
        line(
            "assistant/chunk",
            serde_json::json!({ "delta": format!("历史回答{i}") }),
            true,
        );
        line(
            "assistant/message",
            serde_json::json!({ "content": format!("历史回答{i}"), "id": format!("seed-a-{i}") }),
            false,
        );
        line("step/end", serde_json::json!({}), false);
        line("turn/end", serde_json::json!({}), false);
    }
    out
}

/// 分页尾窗 + 直播发送回归锁:长历史(60 轮 = 120 surface 消息 >
/// 尾窗 100)重开后 history 走分页(has_more=true,仅尾窗投影),
/// 此时发送新消息,用户气泡必须照常出现。
#[gpui_kit::test]
fn seeded_tail_history_live_send_shows_user_bubble(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("liuma-seed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("种子目录创建失败");
    let seed = dir.join("seed-history.jsonl");
    std::fs::write(&seed, seed_history_log(60)).expect("种子日志写入失败");
    send_roundtrip(cx, true, "分页后直播消息", Some(&seed));
    let _ = std::fs::remove_dir_all(&dir);
}

/// @ 补全回归锁:①长标题会话行必须单行截断——换行文本会溢出定高
/// 行框叠绘到后续行(实测报障);②会话候选与文件候选同上限
/// (MAX_RESULTS=20),否则会话多时补全卡一路顶到窗高。
#[gpui_kit::test]
fn at_completion_rows_truncate_and_cap(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "at-rows");
    // 真实造数:host 侧建 25 只长标题会话(create_session + rename)。
    // 此前直接注入 store 态,会被装配期 session-added 帧的迟到
    // refresh_list 覆盖回真实清单(实测并行负载下 sessions.len()
    // 回落 1、候选永久丢失);真实数据重拉不变,免疫覆盖。
    // 注:list_sessions 按 updated_at 降序,同秒建立顺序不稳定 ——
    // 封顶断言按渲染集合大小,不按具体索引;rename 落标题截断到
    // 120 字符,selector 必须用同一截断值
    let title = |i: usize| -> String {
        format!("长标题会话{i:02}——{}", long_para(i))
            .chars()
            .take(120)
            .collect()
    };
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    // rename 走宿主异步通道(title/set 事件落档);批量提交后轮询完成
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    let ids: Vec<String> = (0..25usize)
        .map(|i| host.create_session(Some(format!("s-at-{i:02}")), None, None))
        .collect();
    let rx = cx.update(|app| {
        store.update(app, |st, _cx| {
            st.bridge.call(async move {
                for (i, id) in ids.iter().enumerate() {
                    host.rename(id, &title(i)).await.expect("rename 失败");
                }
                done2.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        })
    });
    cx.spawn(async move |_cx| {
        let _ = rx.await;
    })
    .detach();
    for _ in 0..300 {
        cx.run_until_parked();
        if done.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        done.load(std::sync::atomic::Ordering::SeqCst),
        "批量 rename 未完成"
    );
    cx.update(|app| store.update(app, |st, cx| st.refresh_list(cx)));
    // 聚焦 composer 输入「@」,触发补全(Change → update_at_completion)
    let bounds = wcx
        .debug_bounds("composer-hit")
        .expect("composer 输入区缺失");
    wcx.simulate_click(
        gpui_kit::Point {
            x: bounds.origin.x + bounds.size.width / 2.,
            y: bounds.origin.y + bounds.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_input("@");
    wcx.run_until_parked();

    let row_sel =
        |i: usize| -> &'static str { Box::leak(format!("at-row-{}", title(i)).into_boxed_str()) };
    // 等补全卡出现
    let mut visible = false;
    for _ in 0..150 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds("at-completion-anchor").is_some() {
            visible = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(visible, "@ 补全卡未出现");
    let _ = std::fs::remove_dir_all(root);

    // 候选行可能晚于锚点渲染:任意渲染行出现要轮询,凑齐后按集合断言
    // (顺序不敏感 —— list_sessions 同秒建立排序不稳)
    let mut rendered: Vec<usize> = Vec::new();
    for _ in 0..150 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        rendered = (0..25usize)
            .filter(|&i| wcx.debug_bounds(row_sel(i)).is_some())
            .collect();
        if !rendered.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        !rendered.is_empty(),
        "会话行未渲染(候选未回流;sessions.len()={})",
        cx.update(|app| store.read(app).state.sessions.len())
    );

    // ① 截断:行高保持定高,截断包装层(-text)不得超一行
    // (无截断时文本换行,该层高度为多行 ≈ 行高 3 倍)
    for &i in rendered.iter().take(3) {
        let row = wcx
            .debug_bounds(row_sel(i))
            .unwrap_or_else(|| panic!("会话行 {i} 未渲染"));
        assert!(
            row.size.height <= px(32.),
            "行 {i} 高度 {} 超 32px",
            row.size.height
        );
        let text_sel: &'static str = Box::leak(format!("{}-text", row_sel(i)).into_boxed_str());
        let text = wcx
            .debug_bounds(text_sel)
            .unwrap_or_else(|| panic!("行 {i} 文本层缺失"));
        assert!(
            text.size.height <= px(24.),
            "行 {i} 文本层高 {} = 多行(截断失效)",
            text.size.height
        );
    }
    // 行间不重叠
    if let [first, second, ..] = rendered.as_slice() {
        let (a, b) = (
            wcx.debug_bounds(row_sel(*first)).unwrap(),
            wcx.debug_bounds(row_sel(*second)).unwrap(),
        );
        assert!(
            b.origin.y >= a.origin.y + a.size.height - px(1.),
            "行 {second} 与行 {first} 竖向重叠"
        );
    }
    // ② 封顶:候选上限 20,渲染数不得超
    assert!(
        rendered.len() <= 20,
        "渲染 {} 行超上限(封顶失效)",
        rendered.len()
    );
}

/// @file 候选索引回归锁:全盘候选来自**后台构建**的工作区索引,UI 线程
/// 不扫盘(此前每次按键都在主线程同步 scan_workspace,上限 1 万条——
/// 含大型 target/ 的工作区直接卡住输入)。锁两段:① 补全探测返回时
/// 构建只在途(`cx.update` 不泵任务——同步扫盘在此处已能拿到候选);
/// ② 泵任务后索引落地,补全卡拿到工作区里的真实文件。
#[gpui_kit::test]
fn at_file_index_arrives_from_background_build(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "at-index");
    let ws = cx.update(|app| store.read(app).current_workspace_dir().expect("工作区根"));
    std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
    std::fs::write(ws.join("src/at_index_probe.rs"), "").expect("write probe");
    let input = cx.update(|app| {
        store
            .read(app)
            .chat
            .composer_input
            .clone()
            .expect("composer 输入")
    });
    let probe = |app: &mut App| {
        store.read(app).chat.at_completion.as_ref().and_then(|at| {
            at.files
                .iter()
                .find(|f| f.path == "src/at_index_probe.rs")
                .cloned()
        })
    };
    // 触发前:无索引、无候选
    assert!(cx.update(|app| store.read(app).chat.file_index.candidates(&ws).is_none()));
    assert_eq!(cx.update(probe), None);

    // 置入 `@` 前缀(光标置于末尾)并直接驱动补全探测(update 不泵任务)
    wcx.update(|window, cx| {
        use gpui_kit::component::RopeExt as _;
        input.update(cx, |s, cx| {
            s.set_value("@at_index_probe", window, cx);
            let pos = s.text().offset_to_position("@at_index_probe".len());
            s.set_cursor_position(pos, window, cx);
        });
    });
    cx.update(|app| store.update(app, |st, cx| st.update_at_completion(cx)));
    // ① UI 线程未同步扫盘:探测返回时构建仅在途,索引与候选都还没出现
    cx.update(|app| {
        let st = store.read(app);
        assert!(
            st.chat.file_index.candidates(&ws).is_none(),
            "探测只应发起构建,不得同步建索引"
        );
        assert!(probe(app).is_none(), "候选不得在 UI 线程同步算出");
    });

    // ② 后台构建落地 → 补全卡重算候选(轮询有界)
    let mut found = cx.update(probe);
    for _ in 0..150 {
        if found.is_some() {
            break;
        }
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
        found = cx.update(probe);
    }
    assert!(
        found.is_some(),
        "后台索引建成后文件候选应含 src/at_index_probe.rs"
    );
    // 索引已入账且对应当前工作区根
    assert!(cx.update(|app| store.read(app).chat.file_index.candidates(&ws).is_some()));
    let _ = std::fs::remove_dir_all(root);
}

/// 图片粘贴全链路:剪贴板含图 → cmd-v → 入草稿附件轨。
/// 回归锚:元素级 capture_key_down 永不触发(gpui 分发序 =
/// interceptor → key binding → 元素 listener;输入框 Paste binding 在
/// 第二步就消费 cmd-v),修复落在 App 级 intercept_keystrokes。
#[gpui_kit::test]
fn paste_clipboard_image_lands_in_draft(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "paste-img");
    // 造 2×2 红点 PNG → 剪贴板图条目
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([255, 0, 0, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let item = gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(
        gpui_kit::ImageFormat::Png,
        png,
    ));
    cx.write_to_clipboard(item);

    // 聚焦输入框后按 cmd-v
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.simulate_keystrokes(&format!("{SECONDARY_MOD}-v"));
    cx.run_until_parked();

    let n = cx.update(|app| {
        store
            .read(app)
            .attachments
            .drafts
            .iter()
            .filter(|d| matches!(d, DraftAttachment::Image(_)))
            .count()
    });
    assert_eq!(n, 1, "主修饰键+V 粘贴图片应入草稿轨,实际 {n} 张");
    let _ = std::fs::remove_dir_all(root);
}

/// 截图粘贴修复:剪贴板文本恰为现存图片文件路径 → cmd-v 按图片入轨并
/// 阻断文本粘贴。回归锚:截图工具(微信等)拷图 = 图条目 + 路径文本
/// 条目并存,gpui mac 读剪贴板 string-first,图条目被路径字符串遮蔽,
/// 路径文本被照常粘进输入框。
#[gpui_kit::test]
fn paste_image_file_path_attaches_image(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "paste-img-path");
    // 临时目录写真 PNG,剪贴板放它的路径文本(复刻微信截图行为)
    let dir = root.join("shot");
    std::fs::create_dir_all(&dir).expect("mkdir shot");
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([7, 8, 9, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let img_path = dir.join("InputTemp-abc.png");
    std::fs::write(&img_path, &png).expect("write png");
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
        img_path.display().to_string(),
    ));

    // 聚焦输入框后按 cmd-v
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.simulate_keystrokes(&format!("{SECONDARY_MOD}-v"));
    cx.run_until_parked();

    let (images, files, text) = cx.update(|app| {
        use gpui_kit::component::input::TextareaState;
        let st = store.read(app);
        let text = st
            .chat
            .composer_input
            .as_ref()
            .map(|e| TextareaState::value(e.read(app)).to_string());
        (
            st.attachments
                .drafts
                .iter()
                .filter(|d| matches!(d, DraftAttachment::Image(_)))
                .count(),
            st.attachments.drafts.len(),
            text,
        )
    });
    assert_eq!(images, 1, "路径文本 cmd-v 应按图片入轨,实际 {images} 张");
    assert_eq!(files, 1, "不得同时入文件轨(嗅探为图走图片管线)");
    assert!(
        text.as_deref().is_none_or(|t| t.trim().is_empty()),
        "路径文本不得粘进输入框,实际 {text:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 保守边界:不存在的 .png 路径文本不是图片 → 不入轨,文本照常粘贴
/// (不把普通路径文本吞成附件)。
#[gpui_kit::test]
fn paste_missing_image_path_stays_text(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "paste-missing-path");
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(format!(
        "{}{}",
        root.display(),
        "/ghost/不存在-2e3856.png"
    )));

    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.simulate_keystrokes(&format!("{SECONDARY_MOD}-v"));
    cx.run_until_parked();

    let (drafts, text) = cx.update(|app| {
        use gpui_kit::component::input::TextareaState;
        let st = store.read(app);
        let text = st
            .chat
            .composer_input
            .as_ref()
            .map(|e| TextareaState::value(e.read(app)).to_string());
        (st.attachments.drafts.len(), text)
    });
    assert_eq!(drafts, 0, "不存在的路径不得入轨");
    assert!(
        text.as_deref().is_some_and(|t| t.contains("不存在-2e3856")),
        "非图片路径文本应照常粘贴进输入框,实际 {text:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 附件分流与文件卡:intake 按文件头嗅探——图片入字节管线(草稿图),
/// 文档直传源路径入草稿文件(此前非图片整批拒收);草稿文件卡渲染
/// (240×64 徽章+名称+meta),历史消息 file 块渲染同族文件卡
#[gpui_kit::test]
fn file_attachments_intake_and_cards_render(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "file-att");
    // 夹具:一张真 PNG + 一个 md 文档
    let dir = root.join("att");
    std::fs::create_dir_all(&dir).expect("mkdir att");
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([1, 2, 3, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let img_path = dir.join("shot.png");
    std::fs::write(&img_path, &png).expect("write png");
    let doc_path = dir.join("功能清单.md");
    std::fs::write(&doc_path, "# 清单\n\n正文").expect("write md");

    // 先文档后图片(锁定插入序:此前双数组实现图片恒在前,顺序丢失)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.intake_dropped_paths(&[doc_path.clone(), img_path.clone()]);
        });
    });
    cx.run_until_parked();
    let (img_ids, files) = cx.update(|app| {
        let st = store.read(app);
        (
            st.attachments
                .drafts
                .iter()
                .filter_map(|d| match d {
                    DraftAttachment::Image(im) => Some(im.id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            st.attachments
                .drafts
                .iter()
                .filter_map(|d| match d {
                    DraftAttachment::File(f) => Some(f.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(img_ids.len(), 1, "图片应入草稿图轨");
    assert_eq!(files.len(), 1, "文档应入草稿文件轨(而非拒收)");
    assert_eq!(files[0].name, "功能清单.md");

    // 插入序锁:单一列表中文件在前图片在后(单一有序列表)
    let order_ok = cx.update(|app| {
        let drafts = &store.read(app).attachments.drafts;
        let file_pos = drafts
            .iter()
            .position(|d| matches!(d, DraftAttachment::File(_)));
        let img_pos = drafts
            .iter()
            .position(|d| matches!(d, DraftAttachment::Image(_)));
        matches!((file_pos, img_pos), (Some(f), Some(i)) if f < i)
    });
    assert!(order_ok, "草稿序应为插入序(文件先图片后)");

    // 渲染序锁:轨道 x 序与列表序一致(文件卡在图左)
    wcx.refresh().expect("刷新失败");
    let sel: &'static str = Box::leak(format!("draft-file-{}", files[0].id).into_boxed_str());
    let file_bounds = wcx.debug_bounds(sel).expect("草稿文件卡未渲染");
    assert_eq!(
        file_bounds.size.height,
        px(64.),
        "文件卡高度塌陷(包裹层尺寸传导断裂)"
    );
    let img_sel: &'static str = Box::leak(format!("draft-img-{}", img_ids[0]).into_boxed_str());
    let img_bounds = wcx.debug_bounds(img_sel).expect("草稿图卡未渲染");
    assert_eq!(img_bounds.size.height, px(64.), "图卡高度塌陷");
    assert!(
        file_bounds.origin.x < img_bounds.origin.x,
        "轨道渲染序应与插入序一致(文件卡应在图左)"
    );

    // 历史 file 块 → 同族文件卡(先注入投影节点:空会话 hero 态不渲染聊天栈)
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:f".into(),
                text: "带文件的消息".into(),
                images: vec![],
                files: vec![serde_json::json!({
                    "type": "file",
                    "attachment": {
                        "attachmentId": format!("sha256:{}", "c".repeat(64)),
                        "name": "报告.pdf",
                        "bytes": 18_874_368u64,
                    }
                })],
                time: 0,
            });
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("message-files").is_some(),
        "历史文件卡未渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 草稿轨端箭头:溢出 → 右箭头浮现;点击翻页到
/// 轨尾 → 左现右隐;再点左回到轨头 → 左隐右现;轨头新增附件 → 弹簧
/// 滚尾露出(左现右隐)。轨高恒 82(10+6+64+2,含移除钮骑缝外溢)。可见性
/// 断言双通道:debug_bounds 验「画过」,store 的 rail_edges Cell 验
/// 「当前应在」(debug_bounds 只增不清,隐没态只能靠状态)。
/// 回归锁:①可见性由 canvas paint 期从最新滚动几何推导 + 变化才
/// notify;②翻页走弹簧(rail_scroll_target 为唯一写主,句柄每帧被
/// 弹簧覆写)——offset 收敛到目标才算到位
/// 等轨道收敛:advance_clock 驱动弹簧帧 + refresh 轮询(canvas 推导
/// 的 notify 收敛帧不保证被 run_until_parked 驱动),判据 = 偏移贴住
/// 目标且 edges 两轮不变
macro_rules! rail_settle {
    ($wcx:expr, $cx:expr, $store:expr) => {
        for _ in 0..12 {
            let a = $cx.update(|app| {
                let st = $store.read(app);
                (
                    st.attachments.rail_scroll_target.get(),
                    st.attachments.rail_edges.get(),
                    st.attachments.scroll_handle.offset().x.as_f32(),
                )
            });
            // 弹簧步进读执行器时钟(gpui-pre 0.3.11 起 Animation 不再读
            // Instant::now(),墙钟睡眠管不着),推进测试时钟喂帧;预算须
            // 远大于弹簧收敛(~0.6s)
            $cx.executor()
                .advance_clock(std::time::Duration::from_millis(120));
            $wcx.refresh().expect("刷新失败");
            $cx.run_until_parked();
            $wcx.refresh().expect("刷新失败");
            let b = $cx.update(|app| {
                let st = $store.read(app);
                (
                    st.attachments.rail_scroll_target.get(),
                    st.attachments.rail_edges.get(),
                    st.attachments.scroll_handle.offset().x.as_f32(),
                )
            });
            if (a.2 - a.0).abs() < 1. && (b.2 - b.0).abs() < 1. && a.1 == b.1 {
                break;
            }
        }
    };
}

#[gpui_kit::test]
fn draft_rail_edge_arrows_page_overflow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "rail-arrows");
    let dir = root.join("arrows");
    std::fs::create_dir_all(&dir).expect("mkdir arrows");
    // 8 份文档(8×240 + 7×gap ≈ 1990px,必溢出测试窗宽)
    let mut paths = Vec::new();
    for i in 0..8 {
        let p = dir.join(format!("文档{i}.pdf"));
        std::fs::write(&p, b"pdf").expect("write pdf");
        paths.push(p);
    }
    cx.update(|app| {
        store.update(app, |st, _| st.intake_dropped_paths(&paths));
    });
    cx.run_until_parked();
    // 首帧几何观察哨把 (false, true) 写进 store 并 notify,收敛帧画
    // 出右箭头(左箭头不画:轨头无已滚过内容)
    rail_settle!(wcx, cx, store);
    assert_eq!(
        cx.update(|app| store.read(app).attachments.rail_edges.get()),
        (false, true),
        "溢出时右箭头应可见、左箭头应隐藏"
    );
    assert!(
        wcx.debug_bounds("draft-rail-arrow-right").is_some(),
        "右箭头未绘制"
    );
    let rail_h = wcx
        .debug_bounds("draft-rail")
        .expect("rail bounds")
        .size
        .height;
    assert_eq!(
        rail_h,
        px(82.),
        "轨高应为 10+6+64+2(移除钮骑缝外溢),实际 {rail_h:?}"
    );

    // 点右箭头逐步翻页(一步 = max(视口-64, 200),窗宽不足时需多
    // 步)直到轨尾(左现右隐);再点左箭头逐页回轨头(左隐右现)
    let edges = |store: &Entity<AppStore>, cx: &mut TestAppContext| {
        cx.update(|app| store.read(app).attachments.rail_edges.get())
    };
    for _ in 0..5 {
        if edges(&store, cx) == (true, false) {
            break;
        }
        let at = wcx
            .debug_bounds("draft-rail-arrow-right")
            .expect("右箭头 bounds")
            .center();
        wcx.simulate_click(at, gpui_kit::Modifiers::default());
        rail_settle!(wcx, cx, store);
    }
    assert_eq!(
        edges(&store, cx),
        (true, false),
        "反复翻页后应到轨尾(左现右隐)"
    );
    assert!(
        wcx.debug_bounds("draft-rail-arrow-left").is_some(),
        "左箭头未绘制"
    );
    let at_end = cx.update(|app| store.read(app).attachments.scroll_handle.offset().x);
    assert!(at_end < px(-1.), "翻页后应已离开轨头,实际 {at_end:?}");

    for _ in 0..5 {
        if edges(&store, cx) == (false, true) {
            break;
        }
        let at = wcx
            .debug_bounds("draft-rail-arrow-left")
            .expect("左箭头 bounds")
            .center();
        wcx.simulate_click(at, gpui_kit::Modifiers::default());
        rail_settle!(wcx, cx, store);
    }
    assert_eq!(
        edges(&store, cx),
        (false, true),
        "逐页回退后应到轨头(左隐右现)"
    );
    let back_home = cx.update(|app| store.read(app).attachments.scroll_handle.offset().x);
    assert_eq!(back_home, px(0.), "应精确回到轨头");

    // 轨头新增附件 → 自动滚到轨尾露出:右箭头随位置到尾而隐
    let p9 = dir.join("文档8.pdf");
    std::fs::write(&p9, b"pdf").expect("write pdf");
    cx.update(|app| {
        store.update(app, |st, _| st.intake_dropped_paths(&[p9]));
    });
    rail_settle!(wcx, cx, store);
    assert_eq!(
        cx.update(|app| store.read(app).attachments.rail_edges.get()),
        (true, false),
        "新增附件应自动滚到轨尾露出(左现右隐)"
    );
    let _ = std::fs::remove_dir_all(root);

    // 不溢出:单份文档 → 两端箭头都不画,轨高同 76(独立窗口:
    // debug_bounds 只增不清,同窗无法二次观测)
    let (store, mut wcx, root) = menu_harness(cx, "rail-arrows-1");
    let dir = root.join("arrows");
    std::fs::create_dir_all(&dir).expect("mkdir arrows");
    let p = dir.join("文档0.pdf");
    std::fs::write(&p, b"pdf").expect("write pdf");
    cx.update(|app| {
        store.update(app, |st, _| st.intake_dropped_paths(&[p]));
    });
    rail_settle!(wcx, cx, store);
    assert_eq!(
        cx.update(|app| store.read(app).attachments.rail_edges.get()),
        (false, false),
        "不溢出时两端箭头都应隐藏"
    );
    assert!(
        wcx.debug_bounds("draft-rail-arrow-left").is_none()
            && wcx.debug_bounds("draft-rail-arrow-right").is_none(),
        "不溢出时不应绘制任何箭头"
    );
    let rail_h = wcx
        .debug_bounds("draft-rail")
        .expect("rail bounds")
        .size
        .height;
    assert_eq!(
        rail_h,
        px(82.),
        "轨高应为 10+6+64+2(移除钮骑缝外溢),实际 {rail_h:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 外部文件拖放全链路:OS 拖放经 gpui-pre 翻译为内部 active_drag
/// (Entered 携带真实路径)→ 拖入期间邀请蒙层在场 → 松手(Submit
/// 翻译为 MouseUp)蒙层即落点,路径 intake 入草稿文件轨 → Ended 清理。
/// 回归:真拖放入窗此前不可达(仅对话框+粘贴两入口)
#[gpui_kit::test]
fn file_drop_overlay_invites_and_intakes(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "file-drop");
    let doc_path = root.join("拖入清单.md");
    std::fs::write(&doc_path, "# 拖入\n\n内容").expect("write md");

    // Entered:蒙层出现(active_drag 置位 → 全屏重绘)
    wcx.simulate_event(gpui_kit::FileDropEvent::Entered {
        position: gpui_kit::point(px(200.), px(200.)),
        paths: ExternalPaths(smallvec::smallvec![doc_path.clone()]),
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("drop-overlay").is_some(),
        "拖入时邀请蒙层未出现"
    );

    // Submit:松手 → 蒙层即落点,intake 分流入草稿文件轨
    wcx.simulate_event(gpui_kit::FileDropEvent::Submit {
        position: gpui_kit::point(px(200.), px(200.)),
    });
    cx.run_until_parked();
    let files = cx.update(|app| {
        store
            .read(app)
            .attachments
            .drafts
            .iter()
            .filter_map(|d| match d {
                DraftAttachment::File(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(files.len(), 1, "松手应入草稿文件轨");
    assert_eq!(files[0], "拖入清单.md");

    // Ended:拖放会话结束,active_drag 清理
    wcx.simulate_event(gpui_kit::FileDropEvent::Ended);
    cx.run_until_parked();
    let dragging = cx.update(|app| app.has_active_drag());
    assert!(!dragging, "Ended 后 active_drag 应清理");
    let _ = std::fs::remove_dir_all(root);
}

/// 历史图点击开 Lightbox:消息图块(attachmentId 定位)接 on_click →
/// 打开根级 Lightbox。回归:此前仅草稿卡可点,历史图块无预览入口
#[gpui_kit::test]
fn history_image_click_opens_lightbox(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "hist-img");
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([9, 9, 9, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let aid = format!("sha256:{}", "d".repeat(64));
    cx.update(|app| {
        store.update(app, |st, _| {
            st.attachments.image_cache.insert(
                aid.clone(),
                std::sync::Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png)),
            );
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:i".into(),
                text: "看图".into(),
                images: vec![serde_json::json!({
                    "type": "image",
                    "attachment": {
                        "attachmentId": aid,
                        "mediaType": "image/png",
                        "bytes": 100u64,
                        "width": 2,
                        "height": 2,
                    }
                })],
                files: vec![],
                time: 0,
            });
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let sel: &'static str = Box::leak(format!("msg-img-{aid}").into_boxed_str());
    assert!(wcx.debug_bounds(sel).is_some(), "历史图块未渲染");
    click_sel(&mut wcx, sel);
    cx.run_until_parked();
    let lb = cx.update(|app| store.read(app).attachments.lightbox.clone());
    assert!(lb.is_some(), "点击历史图应打开 Lightbox");
    assert_eq!(lb.unwrap().0, aid, "Lightbox 应以 attachmentId 打开");
    let _ = std::fs::remove_dir_all(root);
}

/// 命令行渲染与移除:点带参命令(goal)→ 命令行(品牌色 /命令 + hint)
/// 在场;点 × 清除(输入参数保留为普通文本)。plan 已改无 hint 即点
/// 即执行,不再走命令行
#[gpui_kit::test]
fn command_line_renders_and_clears(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "cmdline");
    // 命令菜单里已无带 hint 的命令(/model 砍、/goal 暂藏),chip 路径
    // 由技能与 store 直驱;此处直驱设待发命令(带 hint)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_pending_command("goal", Some("[clear | 目标文本]".into()), cx)
        })
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("composer-command-line").is_some(),
        "命令行未渲染"
    );
    click_sel(&mut wcx, "composer-command-clear");
    cx.run_until_parked();
    let cleared = cx.update(|app| store.read(app).chat.pending_command.is_none());
    assert!(cleared, "× 应清除命令行");
    let _ = std::fs::remove_dir_all(root);
}

/// 切换会话丢弃命令行:命令行是输入意图不是会话状态——残留会在
/// 别的会话发送时被拼上 /命令(跨会话污染)。夹具直驱设待发命令
/// (命令菜单已无带 hint 项:/model 砍、/goal 暂藏)
#[gpui_kit::test]
fn command_line_cleared_on_session_switch(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "cmdline-switch");
    cx.update(|app| store.update(app, |st, cx| st.set_pending_command("goal", None, cx)));
    let set = cx.update(|app| store.read(app).chat.pending_command.is_some());
    assert!(set, "命令行应已设置");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| store.update(app, |st, cx| st.open_session(&id, cx)));
    let cleared = cx.update(|app| store.read(app).chat.pending_command.is_none());
    assert!(cleared, "切换会话应丢弃命令行");
    let _ = std::fs::remove_dir_all(root);
}

/// 技能节渲染与草稿 chip:`/` 菜单打开时列出 session_skills 候选(项目根
/// 夹具;用户根已被 harness 隔离),点技能行落 pending chip(标题 =
/// 技能名,发送拼 /name args 走 host 手势注入)。user-invocable only、
/// 「仅用户」标由 session_skills 面保证,此处锁渲染与点击路径
#[gpui_kit::test]
fn skill_menu_section_sets_pending_chip(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "skill-menu");
    // 项目根技能夹具(ws 无 .git → 项目根 = ws 自身)
    let skill_dir = root
        .join("ws")
        .join(".agents")
        .join("skills")
        .join("repo-review");
    std::fs::create_dir_all(&skill_dir).expect("mkdir skill");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: repo-review\ndescription: Reviews the repo\n---\nbody",
    )
    .expect("write SKILL.md");
    // 打开 `/` 菜单(打开时刷新技能候选)
    click_sel(&mut wcx, "composer-cmd");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let skill_sel: &'static str = Box::leak("repo-review".to_string().into_boxed_str());
    assert!(
        wcx.debug_bounds(skill_sel).is_some(),
        "技能节行未渲染(session_skills 候选缺失)"
    );
    // 点技能行 → 草稿 chip(pending_command = 技能名)
    click_sel(&mut wcx, skill_sel);
    cx.run_until_parked();
    let pending = cx.update(|app| {
        store
            .read(app)
            .chat
            .pending_command
            .as_ref()
            .map(|p| p.name.clone())
    });
    assert_eq!(
        pending.as_deref(),
        Some("repo-review"),
        "技能行应设 pending chip"
    );
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-command-line").is_some(),
        "技能 chip 命令行未渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 附件入口形态锁:图片附件 = 底排独立圆钮(位于 + 与权限 chip 之间),
/// 不在命令菜单内(菜单开态无「图片附件」行;卡照常开)
#[gpui_kit::test]
fn attach_entry_is_standalone_button_not_menu_row(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "attach-entry");
    let cmd = wcx.debug_bounds("composer-cmd").expect("+ 钮 bounds");
    let attach = wcx.debug_bounds("composer-attach").expect("附件钮 bounds");
    let perm = wcx.debug_bounds("chip-perm").expect("权限 chip bounds");
    assert!(
        cmd.origin.x < attach.origin.x && attach.origin.x < perm.origin.x,
        "附件钮应位于 + 与权限 chip 之间(目标形态)"
    );
    // 命令菜单开态:卡在场但无「图片附件」行(缺席可断:此前从未
    // 渲染过,debug_bounds 只增不清)
    click_sel(&mut wcx, "composer-cmd");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("composer-menu-card").is_some(),
        "命令菜单卡未开"
    );
    assert!(
        wcx.debug_bounds("图片附件").is_none(),
        "附件入口不得再以菜单行呈现"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 粘贴提取帮手:剪贴板图片条目 → 字节(截获接线的语义层;capture
/// 键击在测试分发器不触发,接线真机验证)
#[test]
fn clipboard_image_bytes_extracts_image_entries() {
    use crate::features::chat::composer::clipboard_image_bytes;
    let png = b"png-bytes".to_vec();
    let item = gpui_kit::ClipboardItem::new_image(&gpui_kit::Image {
        format: gpui_kit::ImageFormat::Png,
        bytes: png.clone(),
        id: 1,
    });
    assert_eq!(clipboard_image_bytes(&item), vec![png]);
    // 纯文本剪贴板 → 空(不截获,放行默认文本粘贴)
    assert!(clipboard_image_bytes(&gpui_kit::ClipboardItem::new_string("hi".into())).is_empty());
}

/// 纯图片消息可发(composer 空文本 + 草稿图在场):落盘 user/message
/// 含图片块、无文本块——双守卫放宽的回归锁
#[gpui_kit::test]
fn image_only_message_sends(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "img-send");
    // 1x1 PNG(标准最小图;走与粘贴截获同一 intake 入轨)
    let png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
    )
    .unwrap();
    cx.update(|app| {
        store.update(app, |st, _cx| {
            assert!(
                st.intake_images(std::slice::from_ref(&png)),
                "1x1 PNG 应入轨"
            );
        });
    });
    wcx.run_until_parked();

    // 空文本 + 草稿图 → 点发送:user/message 图片块在场且无文本块
    assert!(wcx.debug_bounds("send").is_some(), "发送钮在场(纯图不禁用)");
    click_sel(&mut wcx, "send");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("会话在场");
    let mut found = None;
    for _ in 0..200 {
        wcx.run_until_parked();
        let log = host.export_session_log(&sid).unwrap_or_default();
        found = log
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["type"] == "user/message")
            .map(|v| v["data"]["content"].clone());
        if found.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let content = found.expect("纯图消息应落 user/message");
    assert!(
        content
            .as_array()
            .is_some_and(|a| a.iter().any(|b| b["type"] == "image")),
        "应含图片块:{content}"
    );
    assert!(
        !content
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["type"] == "text"),
        "空文本不应产文本块:{content}"
    );
    let _ = std::fs::remove_dir_all(root);
}

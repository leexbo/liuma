//! 面板终端:生命周期、聚焦与滚动、选区复制、内搜索

use super::support::*;
use super::*;

/// 终端面板:空态清单有终端行;开标签 → 视图在场,真 shell 装配(PTY
/// 面用例,同 pty.rs 单测的 unix 前提);OSC 标题 → 标签文案;同工作区
/// 重复激活不重启(长驻语义);多 tab 各自装配,关一留一;关闭标签即
/// 杀会话(VS Code 心智)。跑法:单测并行偶发仲裁惯例 —— 失败先
/// `-- --test-threads=1` 单跑复判归属
#[gpui_kit::test]
fn panel_terminal_lifecycle(cx: &mut TestAppContext) {
    // PTY 面用例前提:至少一个登录 shell 可用;环境早退必须带断言防假绿
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-panel");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 开面板(无标签 = 空态快捷菜单)
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-row-terminal-0").is_some(),
        "空态清单应有终端行"
    );
    // 开终端标签(NEW 哨兵兑换 id=1):标签与视图在场;shell 装配跨
    // 执行器(blocking 池 → oneshot → gpui 任务),deadline 轮询到会话就位
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx)
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-tab-terminal-1").is_some(),
        "标签条应有终端标签"
    );
    assert!(
        wcx.debug_bounds("panel-terminal-view").is_some(),
        "终端视图应在场"
    );
    let mut assembled: Option<(std::path::PathBuf, u64)> = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let state = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                (
                    id,
                    st.terminal_active_session().map(|s| s.cwd.clone()),
                    id.and_then(|id| st.terminal.tab(id)).map(|t| t.generation),
                    id.and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning),
                )
            })
        });
        if let (Some(_id), Some(cwd), Some(generation), false) = state {
            assembled = Some((cwd, generation));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (id, (cwd, generation)) = (
        cx.update(|app| store.update(app, |st, _| st.terminal_active_id()))
            .expect("终端标签应已激活"),
        assembled.expect("真 shell 应在时限内装配完成"),
    );
    // 会话归属工作区:cwd = 工作区根(harness 的 ws 目录)
    assert!(cwd.ends_with("ws"), "终端 cwd 应为工作区根;got {cwd:?}");
    // OSC 标题 → 标签文案:printf 转义序列,泵排空后落标签记录
    // (开标签已消费 wants_focus,键盘直达 PTY)
    wcx.simulate_input(r"printf '\033]0;mytab\007'");
    wcx.simulate_keystrokes("enter");
    let mut titled = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        titled = cx.update(|app| {
            store.update(app, |st, _| {
                st.terminal.tab(id).map(|t| t.title.as_deref()) == Some(Some("mytab"))
            })
        });
        if titled {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(titled, "OSC 标题应落到标签记录(mytab)");
    // 同工作区重复激活:不重启(代次不变 = 长驻语义)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.activate_panel_tab(panel::PanelTab::Terminal(id), cx)
        });
    });
    cx.run_until_parked();
    let generation_after =
        cx.update(|app| store.update(app, |st, _| st.terminal.tab(id).map(|t| t.generation)));
    assert_eq!(
        Some(generation),
        generation_after,
        "同工作区激活不应重启会话"
    );
    // 多 tab:再开一路(哨兵 → id=2),两路并存且各自装配
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx)
        });
    });
    let id2 = cx.update(|app| store.update(app, |st, _| st.terminal_active_id()));
    assert_eq!(
        id2,
        Some(panel::TerminalTabId(2)),
        "第二路应分配 id=2 并激活"
    );
    let mut both = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        both = cx.update(|app| {
            store.update(app, |st, _| {
                [id, panel::TerminalTabId(2)].iter().all(|t| {
                    st.terminal
                        .tab(*t)
                        .and_then(|tab| tab.session.as_ref())
                        .is_some_and(|s| !s.exited)
                        && !st.terminal.tab(*t).is_some_and(|tab| tab.spawning)
                })
            })
        });
        if both {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(both, "两路终端应在时限内并存装配");
    // 关一留一:关第一路,其会话死、第二路会话保留
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.close_panel_tab(panel::PanelTab::Terminal(id), cx)
        });
    });
    let (first_alive, second_alive) = cx.update(|app| {
        store.update(app, |st, _| {
            (
                st.terminal
                    .tab(id)
                    .and_then(|t| t.session.as_ref())
                    .is_some(),
                st.terminal
                    .tab(panel::TerminalTabId(2))
                    .and_then(|t| t.session.as_ref())
                    .is_some(),
            )
        })
    });
    assert!(!first_alive, "关闭标签应杀对应会话");
    assert!(second_alive, "另一路终端不应被牵连");
    // 关闭剩余标签:会话清空(VS Code 心智)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.close_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId(2)), cx)
        });
    });
    let remaining = cx.update(|app| store.update(app, |st, _| st.terminal.tabs.len()));
    assert_eq!(remaining, 0, "全部关闭后标签记录应撤空");
    let _ = std::fs::remove_dir_all(root);
}

/// 终端交互链路端到端:开标签即聚焦(wants_focus 消费);点击终端区
/// 聚焦;键入经编码 → PTY → 回显进网格;长输出进滚回,滚到顶可见最早
/// 行(历史不丢)。PTY 面用例,前提与仲裁惯例同 panel_terminal_lifecycle
#[gpui_kit::test]
fn panel_terminal_focus_input_scroll(cx: &mut TestAppContext) {
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-interact");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let wait_grid = |cx: &mut TestAppContext,
                     wcx: &mut gpui_kit::VisualTestContext,
                     needle: &'static str,
                     take: fn(&[String], &str) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut hit = false;
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            let text = wcx.update(|_window, app| {
                let st = store.read(app);
                st.terminal_active_session()
                    .map(|s| s.visible_text().join("\n"))
                    .unwrap_or_default()
            });
            if take(&[text], needle) {
                hit = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        hit
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let ready = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                st.terminal_active_session().is_some()
                    && !id
                        .and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning)
            })
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let id = cx
        .update(|app| store.update(app, |st, _| st.terminal_active_id()))
        .expect("终端标签应已激活");
    let assembled =
        cx.update(|app| store.update(app, |st, _| st.terminal_active_session().is_some()));
    assert!(assembled, "真 shell 应在时限内装配完成");
    redraw(cx, &mut wcx);
    // 1) 开标签即聚焦(wants_focus 渲染期消费)
    let focused = wcx.update(|window, app| {
        let handle = store
            .read(app)
            .terminal
            .tab(id)
            .map(|t| t.focus.clone())
            .expect("标签在");
        handle.is_focused(window)
    });
    assert!(focused, "开标签后终端应持有焦点");
    // 2) 点击终端区聚焦
    let center = wcx
        .debug_bounds("panel-terminal-view")
        .expect("终端视图在场");
    wcx.simulate_mouse_down(
        gpui_kit::point(center.center().x, center.center().y),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    wcx.simulate_mouse_up(
        gpui_kit::point(center.center().x, center.center().y),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    cx.run_until_parked();
    let focused_after_click = wcx.update(|window, app| {
        let handle = store
            .read(app)
            .terminal
            .tab(id)
            .map(|t| t.focus.clone())
            .expect("标签在");
        handle.is_focused(window)
    });
    assert!(focused_after_click, "点击终端区应聚焦");
    // 3) 键入 → 编码 → PTY → 回显进网格(端到端焦点证明)
    wcx.simulate_input("echo diag-ok");
    wcx.simulate_keystrokes("enter");
    assert!(
        wait_grid(cx, &mut wcx, "diag-ok", |text, needle| text[0]
            .contains(needle)),
        "键入回显应出现在网格(diag-ok)"
    );
    // 4) 长输出 → 滚回:滚到顶最早行可见(历史不丢)
    wcx.simulate_input("for i in $(seq 1 120); do echo L$i; done");
    wcx.simulate_keystrokes("enter");
    assert!(
        wait_grid(cx, &mut wcx, "L120", |text, needle| text[0]
            .contains(needle)),
        "长输出尾行应在视口(L120)"
    );
    let bottom_sees_top = wcx.update(|_window, app| {
        let st = store.read(app);
        st.terminal_active_session()
            .map(|s| s.visible_text().join("\n"))
            .unwrap_or_default()
            .contains("L1\n")
    });
    assert!(!bottom_sees_top, "视口在底部时最早行不应可见");
    cx.update(|app| {
        store.update(app, |st, cx| st.terminal_scroll(id, 10_000, cx));
    });
    cx.run_until_parked();
    let (offset, rows, top_text) = wcx.update(|_window, app| {
        use alacritty_terminal::grid::Dimensions as _;
        let st = store.read(app);
        st.terminal_active_session()
            .map(|s| {
                (
                    s.term.renderable_content().display_offset,
                    s.term.grid().screen_lines(),
                    s.visible_text().join("\n"),
                )
            })
            .unwrap_or((0, 0, String::new()))
    });
    eprintln!("[diag] offset={offset} rows={rows}");
    assert!(
        offset > 0,
        "滚到顶后 display_offset 应 > 0;offset={offset} rows={rows}"
    );
    assert!(
        top_text.contains("L1\n") || top_text.lines().any(|l| l.trim_end() == "L1"),
        "滚到顶应看到最早输出行;got: {}",
        top_text.lines().take(6).collect::<Vec<_>>().join(" | ")
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 终端选区链路:回显行上拖选 → Term.selection 命中文本;双击取词
/// (语义边界);空白单击清选区。指针坐标从视图 debug bounds + 实测
/// cell 尺寸反推(覆盖 cell_at 换算;move 链走 store 直调,up 走事件)。
/// PTY 面用例,前提与仲裁惯例同 panel_terminal_lifecycle
#[gpui_kit::test]
fn panel_terminal_selection_copy(cx: &mut TestAppContext) {
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-select");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let ready = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                st.terminal_active_session().is_some()
                    && !id
                        .and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning)
            })
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let id = cx
        .update(|app| store.update(app, |st, _| st.terminal_active_id()))
        .expect("终端标签应已激活");
    redraw(cx, &mut wcx);
    wcx.simulate_input("echo 0123456789-selectme");
    wcx.simulate_keystrokes("enter");
    // 等回显行进网格,记下其视口行号
    let out_row = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut hit = None;
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            hit = cx.update(|app| {
                store.update(app, |st, _| {
                    st.terminal_active_session().and_then(|s| {
                        s.visible_text()
                            .iter()
                            .position(|l| l.starts_with("0123456789-selectme"))
                    })
                })
            });
            if hit.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        hit.expect("echo 输出应在视口")
    };
    redraw(cx, &mut wcx);
    let view = wcx
        .debug_bounds("panel-terminal-view")
        .expect("终端视图在场");
    let (cw, ch) = cx
        .update(|app| store.update(app, |st, _| st.terminal.cell))
        .expect("cell 尺寸应已实测");
    use crate::features::terminal::views::{PAD_X, PAD_Y};
    let cell_pt = |col: f32, row: f32| {
        gpui_kit::point(
            view.origin.x + px(PAD_X + col * cw),
            view.origin.y + px(PAD_Y + row * ch),
        )
    };
    // 1) 拖选 `0123456789`(行内 0..=9 列):按下经事件(测 cell_at),
    //    move 经 store 直调,抬起经窗口级事件
    wcx.simulate_mouse_down(
        cell_pt(0.5, out_row as f32 + 0.5),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    redraw(cx, &mut wcx);
    cx.update(|app| {
        store.update(app, |st, cx| {
            use alacritty_terminal::index::Side;
            st.terminal_pointer_drag(id, 9, out_row, Side::Right, cx)
        })
    });
    wcx.simulate_mouse_up(
        cell_pt(9.7, out_row as f32 + 0.5),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    cx.run_until_parked();
    let selected = cx.update(|app| store.update(app, |st, _| st.terminal_selection_text(id)));
    assert_eq!(selected.as_deref(), Some("0123456789"), "拖选应命中数字串");
    // 2) 双击取词:数字格连点两次(与上次拖选起点相距 >1 格,连击判定
    //    先重置);alacritty 默认词边界不含 `-`,整串一词
    let word_pt = cell_pt(4.5, out_row as f32 + 0.5);
    wcx.simulate_mouse_down(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_up(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_down(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_up(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    let word = cx.update(|app| store.update(app, |st, _| st.terminal_selection_text(id)));
    assert_eq!(
        word.as_deref(),
        Some("0123456789-selectme"),
        "双击应取语义词(默认边界连字符归词内)"
    );
    // 3) 空白单击:选区清除
    let cols = cx.update(|app| store.update(app, |st, _| st.terminal.cols)) as f32;
    let blank_pt = cell_pt(cols - 2.0, out_row as f32 + 0.5);
    wcx.simulate_mouse_down(blank_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_up(blank_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    let cleared =
        cx.update(|app| store.update(app, |st, _| st.terminal_selection_text(id).is_none()));
    assert!(cleared, "空白单击应清选区");
    let _ = std::fs::remove_dir_all(root);
}

/// 终端内搜索:开条(输入聚焦)+ 查询命中(计数、滚动定位、当前命中)
/// + next/prev 步进与回卷 + 关闭清态。PTY 面用例,前提与仲裁惯例同
/// panel_terminal_lifecycle
#[gpui_kit::test]
fn panel_terminal_search(cx: &mut TestAppContext) {
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-search");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let ready = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                st.terminal_active_session().is_some()
                    && !id
                        .and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning)
            })
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let id = cx
        .update(|app| store.update(app, |st, _| st.terminal_active_id()))
        .expect("终端标签应已激活");
    redraw(cx, &mut wcx);
    // 300 行输出(远超任何测试视口):needle-2 的命中远在滚回里
    wcx.simulate_input("for i in $(seq 1 300); do echo needle-$i; done");
    wcx.simulate_keystrokes("enter");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let hit = cx.update(|app| {
            store.update(app, |st, _| {
                st.terminal_active_session()
                    .map(|s| s.visible_text().iter().any(|l| l.contains("needle-300")))
                    .unwrap_or(false)
            })
        });
        if hit || std::time::Instant::now() > deadline {
            assert!(hit, "300 行输出应在时限内进网格");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    redraw(cx, &mut wcx);
    // 开搜索条 + 查询:needle-2 命中 11 条(自身与 20..=29)
    wcx.update(|window, app| {
        store.update(app, |st, cx| st.terminal_search_open(id, window, cx));
    });
    cx.run_until_parked();
    cx.update(|app| {
        store.update(app, |st, cx| st.terminal_search_query(id, "needle-2", cx));
    });
    cx.run_until_parked();
    let (count, current) = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .map(|s| (s.matches.len(), s.current))
                .unwrap_or((0, None))
        })
    });
    assert_eq!(
        count, 111,
        "needle-2 应命中自身、20..=29 与 200..=299 共 111 行"
    );
    let first = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.matches.first().map(|m| *m.start()))
        })
    });
    assert_eq!(current, Some(first.expect("命中非空")), "开查应定位首命中");
    // 首命中远在视口上方:定位后必进滚回(offset > 0)
    let offset = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal_active_session()
                .map(|s| s.term.renderable_content().display_offset)
                .unwrap_or(0)
        })
    });
    assert!(offset > 0, "搜索定位应滚向首命中;offset={offset}");
    // next 前进 → prev 回退 → 11 次 next 回卷回首
    cx.update(|app| store.update(app, |st, cx| st.terminal_search_next(id, cx)));
    let second = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.matches.get(1).map(|m| *m.start()))
        })
    });
    let moved = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.current)
        })
    });
    assert_eq!(moved, second, "next 应前进到第二命中");
    cx.update(|app| store.update(app, |st, cx| st.terminal_search_prev(id, cx)));
    let back = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.current)
        })
    });
    assert_eq!(back, Some(first.expect("命中非空")), "prev 应回退到首命中");
    for _ in 0..111 {
        cx.update(|app| store.update(app, |st, cx| st.terminal_search_next(id, cx)));
    }
    let wrapped = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.current)
        })
    });
    assert_eq!(
        wrapped,
        Some(first.expect("命中非空")),
        "111 次 next 应回卷回首命中"
    );
    // 关闭:搜索态清空,焦点还给终端
    wcx.update(|window, app| {
        store.update(app, |st, cx| st.terminal_search_close(id, window, cx));
    });
    let closed = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal.tab(id).is_some_and(|t| t.search.is_none())
        })
    });
    assert!(closed, "关闭后搜索态应清空");
    let _ = std::fs::remove_dir_all(root);
}

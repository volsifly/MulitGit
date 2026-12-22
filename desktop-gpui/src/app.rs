use crate::api::{ApiClient, AppSettings, ChatMessage, FileDetail, Repository};
use crate::diff::{DiffLineKind, SplitDiffRow, UnifiedDiffLine, parse_unified, to_split_rows};
use crate::terminal::{TerminalEvent, TerminalSession};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailTab {
    Diff,
    Preview,
    Ai,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffMode {
    Unified,
    Split,
}

pub struct MulitGitApp {
    api: Arc<ApiClient>,
    roots: Vec<String>,
    repos: Vec<Repository>,
    selected_repo: Option<String>,
    selected_file: Option<String>,
    selected_commit_files: BTreeSet<String>,

    file_detail: Option<FileDetail>,
    unified_diff: Vec<UnifiedDiffLine>,
    split_diff: Vec<SplitDiffRow>,
    file_loading: bool,
    file_req_seq: u64,
    file_cache: HashMap<(String, String), (FileDetail, Vec<UnifiedDiffLine>, Vec<SplitDiffRow>)>,

    detail_tab: DetailTab,
    diff_mode: DiffMode,
    show_settings: bool,

    // AI review state
    ai_scope_all: bool,
    ai_messages: Vec<ChatMessage>,
    ai_input: Entity<InputState>,
    ai_busy: bool,

    // Commit state
    commit_input: Entity<TextareaState>,
    commit_busy: bool,

    // Terminal state
    terminal: Option<TerminalSession>,
    terminal_repo: Option<String>,
    terminal_output: String,
    terminal_input: Entity<InputState>,

    // Settings inputs
    settings: AppSettings,
    settings_base_url: Entity<InputState>,
    settings_model: Entity<InputState>,
    settings_api_key: Entity<InputState>,

    // Status feedback
    status_text: String,
    error_text: Option<String>,
    loading: bool,
}

impl MulitGitApp {
    pub fn new(api: Arc<ApiClient>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ai_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入问题追问 AI（例如：检查边界条件或并发风险）...")
        });
        let commit_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("输入提交信息，或点击上方「AI 生成」按 Conventional Commits 自动撰写...")
        });
        let terminal_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入终端命令后点击发送（如 git status）...")
        });
        let settings_base_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://api.openai.com/v1")
        });
        let settings_model =
            cx.new(|cx| InputState::new(window, cx).placeholder("gpt-4o-mini / claude-sonnet"));
        let settings_api_key = cx.new(|cx| InputState::new(window, cx).placeholder("sk-..."));

        let mut app = Self {
            api,
            roots: Vec::new(),
            repos: Vec::new(),
            selected_repo: None,
            selected_file: None,
            selected_commit_files: BTreeSet::new(),
            file_detail: None,
            unified_diff: Vec::new(),
            split_diff: Vec::new(),
            file_loading: false,
            file_req_seq: 0,
            file_cache: HashMap::new(),
            detail_tab: DetailTab::Diff,
            diff_mode: DiffMode::Unified,
            show_settings: false,
            ai_scope_all: false,
            ai_messages: Vec::new(),
            ai_input,
            ai_busy: false,
            commit_input,
            commit_busy: false,
            terminal: None,
            terminal_repo: None,
            terminal_output: String::new(),
            terminal_input,
            settings: AppSettings::default(),
            settings_base_url,
            settings_model,
            settings_api_key,
            status_text: "已连接本地 Go 后端，正在加载仓库...".to_string(),
            error_text: None,
            loading: false,
        };

        app.refresh_repos(cx);
        app.load_settings(window, cx);
        app.start_terminal_poller(cx);
        app
    }

    fn start_terminal_poller(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let keep_going = this.update(cx, |app, cx| {
                    app.drain_terminal_events(cx);
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn drain_terminal_events(&mut self, cx: &mut Context<Self>) {
        let mut events = Vec::new();
        if let Some(session) = &self.terminal {
            while let Ok(evt) = session.event_rx.try_recv() {
                events.push(evt);
            }
        }
        if events.is_empty() {
            return;
        }
        let mut closed = false;
        for evt in events {
            match evt {
                TerminalEvent::Ready { shell, path } => {
                    self.append_terminal_output(&format!("[已连接 {shell} @ {path}]\n"));
                }
                TerminalEvent::Output(chunk) => {
                    self.append_terminal_output(&chunk);
                }
                TerminalEvent::RepoUpdated(repo) => {
                    self.upsert_repo(repo);
                }
                TerminalEvent::Error(msg) => {
                    self.append_terminal_output(&format!("\n[错误] {msg}\n"));
                }
                TerminalEvent::Closed => {
                    self.append_terminal_output("\n[终端连接已关闭]\n");
                    closed = true;
                }
            }
        }
        if closed {
            self.terminal = None;
        }
        cx.notify();
    }

    fn append_terminal_output(&mut self, text: &str) {
        self.terminal_output.push_str(text);
        const MAX_BYTES: usize = 64 * 1024;
        if self.terminal_output.len() > MAX_BYTES {
            let cut = self.terminal_output.len() - MAX_BYTES;
            let mut idx = cut;
            while idx < self.terminal_output.len() && !self.terminal_output.is_char_boundary(idx) {
                idx += 1;
            }
            self.terminal_output.drain(..idx);
        }
    }

    fn current_repo(&self) -> Option<&Repository> {
        let selected = self.selected_repo.as_deref()?;
        self.repos.iter().find(|r| r.path == selected)
    }

    fn upsert_repo(&mut self, updated: Repository) {
        if let Some(existing) = self.repos.iter_mut().find(|r| r.path == updated.path) {
            *existing = updated;
        } else {
            self.repos.push(updated);
        }
    }

    fn refresh_repos(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error_text = None;
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.list_repos() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.loading = false;
                match res {
                    Ok(data) => {
                        app.roots = data.roots;
                        app.repos = data.repos;
                        app.status_text = format!(
                            "已发现 {} 个仓库（{} 个监控目录）",
                            app.repos.len(),
                            app.roots.len()
                        );
                        if app.selected_repo.is_none()
                            && let Some(first) = app.repos.first()
                        {
                            let path = first.path.clone();
                            app.select_repo(path, cx);
                        }
                    }
                    Err(err) => {
                        app.error_text = Some(format!("加载仓库失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_repo(&mut self, repo_path: String, cx: &mut Context<Self>) {
        self.selected_repo = Some(repo_path.clone());
        self.selected_file = None;
        self.file_detail = None;
        self.unified_diff.clear();
        self.split_diff.clear();
        self.ai_messages.clear();

        if let Some(repo) = self.repos.iter().find(|r| r.path == repo_path) {
            self.selected_commit_files = repo.files.iter().map(|f| f.path.clone()).collect();
            if let Some(first_file) = repo.files.first() {
                let fp = first_file.path.clone();
                self.select_file(fp, cx);
            }
        }

        // Refresh latest status of the selected repo in background.
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.get_repo(&repo_path) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Ok(repo) = res {
                    let first_file = repo.files.first().map(|f| f.path.clone());
                    let is_current = app.selected_repo.as_deref() == Some(repo.path.as_str());
                    app.upsert_repo(repo);
                    if is_current
                        && app.selected_file.is_none()
                        && let Some(fp) = first_file
                    {
                        app.select_file(fp, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();

        if self.detail_tab == DetailTab::Terminal {
            self.ensure_terminal_connected(cx);
        }
        cx.notify();
    }

    fn select_file(&mut self, file_path: String, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            return;
        };
        self.selected_file = Some(file_path.clone());
        self.file_req_seq = self.file_req_seq.wrapping_add(1);
        let req_seq = self.file_req_seq;

        let cache_key = (repo_path.clone(), file_path.clone());
        if let Some((detail, unified, split)) = self.file_cache.get(&cache_key).cloned() {
            self.file_detail = Some(detail);
            self.unified_diff = unified;
            self.split_diff = split;
            self.file_loading = false;
            self.error_text = None;
            cx.notify();
            return;
        }

        self.file_loading = true;
        cx.notify();

        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let detail = api.get_file(&repo_path, &file_path)?;
                    let unified = parse_unified(&detail.diff);
                    let split = to_split_rows(&unified);
                    anyhow::Ok((detail, unified, split))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.file_req_seq != req_seq {
                    return;
                }
                app.file_loading = false;
                match res {
                    Ok((detail, unified, split)) => {
                        app.file_cache
                            .insert(cache_key, (detail.clone(), unified.clone(), split.clone()));
                        app.unified_diff = unified;
                        app.split_diff = split;
                        app.file_detail = Some(detail);
                        app.error_text = None;
                    }
                    Err(err) => {
                        app.error_text = Some(format!("读取文件差异失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_watch_root(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title("选择要监控的本地目录")
                        .pick_folder()
                })
                .await;
            let Some(dir) = picked else {
                return;
            };
            let dir_str = dir.to_string_lossy().to_string();
            let res = cx
                .background_executor()
                .spawn(async move { api.add_root(&dir_str) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(cfg) => {
                        app.roots = cfg.watch_roots;
                        app.status_text = "已添加监控目录，正在扫描仓库...".to_string();
                        app.refresh_repos(cx);
                    }
                    Err(err) => {
                        app.error_text = Some(format!("添加目录失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_watch_root(&mut self, index: usize, cx: &mut Context<Self>) {
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.remove_root(index) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(cfg) => {
                        app.roots = cfg.watch_roots;
                        app.refresh_repos(cx);
                    }
                    Err(err) => {
                        app.error_text = Some(format!("移除目录失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_repo_git_op(&mut self, op: &'static str, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            return;
        };
        self.loading = true;
        self.error_text = None;
        self.status_text = format!("正在执行 git {op}...");
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let res: anyhow::Result<(Repository, String)> = cx
                .background_executor()
                .spawn(async move {
                    match op {
                        "fetch" => Ok((api.fetch_repo(&repo_path)?, "已完成 Fetch".to_string())),
                        "pull" => Ok((api.pull_repo(&repo_path)?, "已完成快进 Pull".to_string())),
                        "push" => {
                            let resp = api.push_repo(&repo_path)?;
                            let msg = if resp.published {
                                "已发布当前分支到 origin"
                            } else {
                                "已完成 Push"
                            };
                            Ok((resp.repo, msg.to_string()))
                        }
                        _ => unreachable!(),
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.loading = false;
                match res {
                    Ok((repo, msg)) => {
                        app.upsert_repo(repo);
                        app.status_text = msg;
                    }
                    Err(err) => {
                        app.error_text = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn discard_file(&mut self, file_path: String, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            return;
        };
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.discard(&repo_path, &file_path) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(repo) => {
                        app.selected_commit_files =
                            repo.files.iter().map(|f| f.path.clone()).collect();
                        app.upsert_repo(repo);
                        app.selected_file = None;
                        app.file_detail = None;
                        app.unified_diff.clear();
                        app.split_diff.clear();
                        app.status_text = "已撤销文件修改".to_string();
                    }
                    Err(err) => {
                        app.error_text = Some(format!("撤销失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send_ai_prompt(&mut self, prompt: String, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            self.error_text = Some("请先选择一个仓库".to_string());
            cx.notify();
            return;
        };
        let trimmed = prompt.trim().to_string();
        if trimmed.is_empty() || self.ai_busy {
            return;
        }
        let scope = if self.ai_scope_all { "all" } else { "file" };
        let file_path = self.selected_file.clone();
        if scope == "file" && file_path.is_none() {
            self.error_text = Some("当前范围是「当前文件」，请先在左侧选择一个变更文件".to_string());
            cx.notify();
            return;
        }

        self.ai_messages.push(ChatMessage {
            role: "user".to_string(),
            content: trimmed,
        });
        let history = self.ai_messages.clone();
        self.ai_busy = true;
        self.error_text = None;
        let api = self.api.clone();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.ai_chat(&repo_path, scope, file_path.as_deref(), &history) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.ai_busy = false;
                match res {
                    Ok(reply) => {
                        app.ai_messages.push(ChatMessage {
                            role: "assistant".to_string(),
                            content: reply,
                        });
                    }
                    Err(err) => {
                        app.error_text = Some(format!("AI 审查失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn generate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            return;
        };
        let files: Vec<String> = self.selected_commit_files.iter().cloned().collect();
        if files.is_empty() {
            self.error_text = Some("请先勾选至少一个变更文件".to_string());
            cx.notify();
            return;
        }
        self.commit_busy = true;
        self.error_text = None;
        let api = self.api.clone();
        let commit_input = self.commit_input.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.ai_commit_message(&repo_path, &files) })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.commit_busy = false;
                match res {
                    Ok(msg) => {
                        commit_input.update(cx, |state, cx| {
                            state.set_value(msg, window, cx);
                        });
                        app.status_text = "已生成提交信息，确认后可点击提交".to_string();
                    }
                    Err(err) => {
                        app.error_text = Some(format!("生成提交信息失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            return;
        };
        let files: Vec<String> = self.selected_commit_files.iter().cloned().collect();
        let message = self.commit_input.read(cx).value().to_string();
        if files.is_empty() || message.trim().is_empty() {
            self.error_text = Some("请填写提交信息并勾选至少一个文件".to_string());
            cx.notify();
            return;
        }
        self.commit_busy = true;
        self.error_text = None;
        let api = self.api.clone();
        let commit_input = self.commit_input.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.commit(&repo_path, &files, &message) })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.commit_busy = false;
                match res {
                    Ok(resp) => {
                        commit_input.update(cx, |state, cx| {
                            state.set_value("", window, cx);
                        });
                        app.selected_commit_files =
                            resp.repo.files.iter().map(|f| f.path.clone()).collect();
                        app.upsert_repo(resp.repo);
                        app.selected_file = None;
                        app.file_detail = None;
                        app.unified_diff.clear();
                        app.split_diff.clear();
                        app.status_text = format!("提交成功（{}）", resp.hash);
                    }
                    Err(err) => {
                        app.error_text = Some(format!("提交失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_terminal_connected(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            return;
        };
        if self.terminal.is_some() && self.terminal_repo.as_deref() == Some(repo_path.as_str()) {
            return;
        }
        self.reconnect_terminal(cx);
    }

    fn reconnect_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(repo_path) = self.selected_repo.clone() else {
            return;
        };
        self.terminal = None;
        self.terminal_repo = Some(repo_path.clone());
        self.terminal_output.clear();
        match self.api.terminal_ws_url(&repo_path) {
            Ok(ws_url) => match TerminalSession::connect(ws_url, self.api.base_url().to_string()) {
                Ok(session) => {
                    session.resize(100, 28);
                    self.terminal = Some(session);
                }
                Err(err) => {
                    self.append_terminal_output(&format!("[连接失败] {err}\n"));
                }
            },
            Err(err) => {
                self.append_terminal_output(&format!("[地址错误] {err}\n"));
            }
        }
        cx.notify();
    }

    fn load_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let base_in = self.settings_base_url.clone();
        let model_in = self.settings_model.clone();
        let key_in = self.settings_api_key.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.get_settings() })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                if let Ok(settings) = res {
                    base_in.update(cx, |s, cx| s.set_value(settings.base_url.clone(), window, cx));
                    model_in.update(cx, |s, cx| s.set_value(settings.model.clone(), window, cx));
                    key_in.update(cx, |s, cx| s.set_value(settings.api_key.clone(), window, cx));
                    app.settings = settings;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        let mut updated = self.settings.clone();
        updated.base_url = self.settings_base_url.read(cx).value().to_string();
        updated.model = self.settings_model.read(cx).value().to_string();
        updated.api_key = self.settings_api_key.read(cx).value().to_string();
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.save_settings(&updated) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(saved) => {
                        app.settings = saved;
                        app.status_text = "设置已保存".to_string();
                        app.error_text = None;
                    }
                    Err(err) => {
                        app.error_text = Some(format!("保存设置失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn test_ai_connection(&mut self, cx: &mut Context<Self>) {
        let key = self.settings_api_key.read(cx).value().to_string();
        let api = self.api.clone();
        self.status_text = "正在测试模型连接...".to_string();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { api.test_ai(&key) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(reply) => {
                        app.status_text = format!("模型连接成功：{reply}");
                        app.error_text = None;
                    }
                    Err(err) => {
                        app.error_text = Some(format!("模型测试失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::component::TitleBar::new()
            .bg(rgb(0xf4f6f5))
            .border_b_0()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pr_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(22.))
                                    .h(px(22.))
                                    .rounded_md()
                                    .bg(rgb(0x233d33))
                                    .text_color(rgb(0xffffff))
                                    .text_xs()
                                    .font_bold()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child("M"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_semibold()
                                            .text_sm()
                                            .text_color(rgb(0x1f2937))
                                            .child("MulitGit"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x8a9992))
                                            .child("LOCAL WORKSPACE"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2p5()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(rgb(0xffffff))
                                    .border_1()
                                    .border_color(rgb(0xe2e8e5))
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(rgb(0x2f6f52))
                                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(rgb(0x22c55e)))
                                    .child("本地运行"),
                            )
                            .child(
                                Button::new("btn-settings")
                                    .xsmall()
                                    .when(self.show_settings, |b| b.primary())
                                    .when(!self.show_settings, |b| b.ghost())
                                    .label("设置")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_settings = !this.show_settings;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("btn-refresh")
                                    .xsmall()
                                    .ghost()
                                    .label("刷新")
                                    .loading(self.loading)
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh_repos(cx))),
                            ),
                    ),
            )
    }

    fn render_workspaces_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_repo = self.selected_repo.clone();

        div()
            .size_full()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(rgb(0xffffff))
            .border_1()
            .border_color(rgb(0xe5e9e7))
            .overflow_hidden()
            .child(
                div()
                    .px_3p5()
                    .pt_3()
                    .pb_2p5()
                    .flex()
                    .items_end()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(0xf0f3f1))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(div().text_xs().text_color(rgb(0x8a9992)).child("WORKSPACES"))
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(rgb(0x1f2937))
                                    .child("监控目录"),
                            ),
                    )
                    .child(
                        Button::new("btn-add-root")
                            .xsmall()
                            .outline()
                            .label("+")
                            .on_click(cx.listener(|this, _, _, cx| this.add_watch_root(cx))),
                    ),
            )
            .when(!self.roots.is_empty(), |el| {
                el.child(
                    div()
                        .max_h(px(90.))
                        .overflow_y_scrollbar()
                        .px_2p5()
                        .py_1p5()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .border_b_1()
                        .border_color(rgb(0xf0f3f1))
                        .children(self.roots.iter().enumerate().map(|(idx, root)| {
                            let short = root.rsplit('/').next().unwrap_or(root);
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_xs()
                                        .truncate()
                                        .text_color(rgb(0x5f7068))
                                        .child(format!("📁 {}", short)),
                                )
                                .child(
                                    Button::new(("rm-root", idx))
                                        .xsmall()
                                        .ghost()
                                        .label("×")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_watch_root(idx, cx);
                                        })),
                                )
                        })),
                )
            })
            .child(
                div()
                    .flex_1()
                    .overflow_y_scrollbar()
                    .px_2()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(self.repos.iter().enumerate().map(|(idx, repo)| {
                        let is_selected = selected_repo.as_deref() == Some(repo.path.as_str());
                        let path = repo.path.clone();
                        let dot_color = if repo.dirty {
                            rgb(0xdc4c3e)
                        } else {
                            rgb(0xcbd5d0)
                        };

                        div()
                            .id(("repo-item", idx))
                            .px_2p5()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .when(is_selected, |el| el.bg(rgb(0xeaf4ef)))
                            .when(!is_selected, |el| el.hover(|s| s.bg(rgb(0xf6f8f7))))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_repo(path.clone(), cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(dot_color))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_sm()
                                            .font_medium()
                                            .truncate()
                                            .text_color(if is_selected {
                                                rgb(0x1e563c)
                                            } else {
                                                rgb(0x2d3732)
                                            })
                                            .child(repo.name.clone()),
                                    )
                                    .when(repo.dirty, |row| {
                                        row.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(0xdc4c3e))
                                                .child(format!("{}", repo.files.len())),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .pl_3p5()
                                    .text_xs()
                                    .truncate()
                                    .text_color(rgb(0x8a9992))
                                    .child(repo.branch.clone()),
                            )
                    })),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(0xf0f3f1))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_xs()
                    .text_color(rgb(0x8a9992))
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(rgb(0x22c55e)))
                    .child(format!("{} 个仓库 · 已连接", self.repos.len())),
            )
    }

    fn render_changes_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let current_repo = self.current_repo();
        let branch_name = current_repo
            .map(|r| r.branch.clone())
            .unwrap_or_else(|| "-".to_string());
        let repo_path = current_repo
            .map(|r| r.path.clone())
            .unwrap_or_else(|| "未选择仓库".to_string());
        let current_files = current_repo.map(|r| r.files.clone()).unwrap_or_default();
        let total_files = current_files.len();
        let selected_count = self.selected_commit_files.len();
        let selected_file = self.selected_file.clone();

        div()
            .size_full()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(rgb(0xffffff))
            .border_1()
            .border_color(rgb(0xe5e9e7))
            .overflow_hidden()
            .child(
                v_resizable("changes-split")
                    .child(
                        resizable_panel().child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .px_3p5()
                                        .pt_3()
                                        .pb_2p5()
                                        .border_b_1()
                                        .border_color(rgb(0xf0f3f1))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_0p5()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(rgb(0x8a9992))
                                                                .child(branch_name),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .child(
                                                                    div()
                                                                        .text_sm()
                                                                        .font_semibold()
                                                                        .text_color(rgb(0x1f2937))
                                                                        .child("变更文件"),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .px_1p5()
                                                                        .py_0p5()
                                                                        .rounded_full()
                                                                        .bg(rgb(0xf0f3f1))
                                                                        .text_xs()
                                                                        .text_color(rgb(0x5f7068))
                                                                        .child(format!(
                                                                            "{total_files}"
                                                                        )),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    Button::new("btn-refresh-files")
                                                        .xsmall()
                                                        .ghost()
                                                        .label("↻")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.file_cache.clear();
                                                            this.refresh_repos(cx);
                                                        })),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .truncate()
                                                .text_color(rgb(0x9ca8a2))
                                                .child(repo_path),
                                        ),
                                )
                                .child(
                                    div()
                                        .px_3p5()
                                        .py_2()
                                        .border_b_1()
                                        .border_color(rgb(0xf0f3f1))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .text_xs()
                                        .text_color(rgb(0x6b7c74))
                                        .child(
                                            Checkbox::new("chk-select-all")
                                                .checked(
                                                    total_files > 0
                                                        && selected_count == total_files,
                                                )
                                                .label("全选")
                                                .on_click(cx.listener(|this, next: &bool, _, cx| {
                                                    if *next {
                                                        if let Some(repo) = this.current_repo() {
                                                            this.selected_commit_files = repo
                                                                .files
                                                                .iter()
                                                                .map(|f| f.path.clone())
                                                                .collect();
                                                        }
                                                    } else {
                                                        this.selected_commit_files.clear();
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                        .child(format!("{selected_count} 已选")),
                                )
                                .child(if current_files.is_empty() {
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap_2()
                                        .px_4()
                                        .child(
                                            div()
                                                .w(px(32.))
                                                .h(px(32.))
                                                .rounded_md()
                                                .bg(rgb(0xeaf4ef))
                                                .text_color(rgb(0x2f7d57))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_sm()
                                                .font_bold()
                                                .child("✓"),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .text_color(rgb(0x374151))
                                                .child("工作区干净"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(0x9ca8a2))
                                                .child("当前仓库没有待提交修改"),
                                        )
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_1()
                                        .overflow_y_scrollbar()
                                        .px_2()
                                        .py_1p5()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .children({
                                            const MAX_VISIBLE_FILES: usize = 200;
                                            let truncated = total_files > MAX_VISIBLE_FILES;
                                            let mut rows: Vec<AnyElement> = current_files
                                                .into_iter()
                                                .take(MAX_VISIBLE_FILES)
                                                .enumerate()
                                                .map(|(idx, file)| {
                                                    let is_selected = selected_file.as_deref()
                                                        == Some(file.path.as_str());
                                                    let checked = self
                                                        .selected_commit_files
                                                        .contains(&file.path);
                                                    let path_for_select = file.path.clone();
                                                    let path_for_check = file.path.clone();
                                                    let path_for_discard = file.path.clone();

                                                    div()
                                                        .id(("file-item", idx))
                                                        .px_2()
                                                        .py_1()
                                                        .rounded_md()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .when(is_selected, |el| {
                                                            el.bg(rgb(0xeaf4ef))
                                                        })
                                                        .when(!is_selected, |el| {
                                                            el.hover(|s| s.bg(rgb(0xf6f8f7)))
                                                        })
                                                        .child(
                                                            Checkbox::new(("chk-file", idx))
                                                                .checked(checked)
                                                                .on_click(cx.listener(
                                                                    move |this, next: &bool, _, cx| {
                                                                        if *next {
                                                                            this.selected_commit_files
                                                                                .insert(
                                                                                    path_for_check
                                                                                        .clone(),
                                                                                );
                                                                        } else {
                                                                            this.selected_commit_files
                                                                                .remove(
                                                                                    &path_for_check,
                                                                                );
                                                                        }
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(("file-open", idx))
                                                                .flex_1()
                                                                .cursor_pointer()
                                                                .overflow_hidden()
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.select_file(
                                                                            path_for_select.clone(),
                                                                            cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .truncate()
                                                                        .text_color(
                                                                            theme.foreground,
                                                                        )
                                                                        .child(file.path.clone()),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(rgb(0x8a9992))
                                                                        .child(format!(
                                                                            "{} {}",
                                                                            file.code.trim(),
                                                                            file.status
                                                                        )),
                                                                ),
                                                        )
                                                        .child(
                                                            Button::new(("discard-file", idx))
                                                                .xsmall()
                                                                .ghost()
                                                                .label("撤销")
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.file_cache.clear();
                                                                        this.discard_file(
                                                                            path_for_discard
                                                                                .clone(),
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        )
                                                        .into_any_element()
                                                })
                                                .collect();
                                            if truncated {
                                                rows.push(
                                                    div()
                                                        .px_2()
                                                        .py_2()
                                                        .text_xs()
                                                        .text_color(rgb(0x8a9992))
                                                        .child(format!(
                                                            "共 {} 个变更文件，为保证流畅仅展示前 {} 条（建议检查 .gitignore）",
                                                            total_files, MAX_VISIBLE_FILES
                                                        ))
                                                        .into_any_element(),
                                                );
                                            }
                                            rows
                                        })
                                        .into_any_element()
                                }),
                        ),
                    )
                    .child(
                        resizable_panel()
                            .size(px(210.))
                            .size_range(px(130.)..px(460.))
                            .child(
                                div()
                                    .size_full()
                                    .p_3()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(rgb(0x8a9992))
                                                    .child("COMMIT MESSAGE"),
                                            )
                                            .child(
                                                Button::new("btn-ai-commit")
                                                    .xsmall()
                                                    .ghost()
                                                    .label(if self.commit_busy {
                                                        "生成中..."
                                                    } else {
                                                        "✦ AI 起草"
                                                    })
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.generate_commit_message(
                                                                window, cx,
                                                            );
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h(px(60.))
                                            .child(Textarea::new(&self.commit_input).h_full()),
                                    )
                                    .child(
                                        Button::new("btn-do-commit")
                                            .small()
                                            .primary()
                                            .w_full()
                                            .label(if self.commit_busy {
                                                "提交中...".to_string()
                                            } else {
                                                format!("提交 {} 个文件", selected_count)
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.file_cache.clear();
                                                this.submit_commit(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }

    fn render_repository_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let repo = self.current_repo();
        let repo_name = repo
            .map(|r| r.name.clone())
            .unwrap_or_else(|| "未选择仓库".to_string());
        let branch = repo
            .map(|r| r.branch.clone())
            .unwrap_or_else(|| "-".to_string());
        let (dirty, file_count, ahead, behind) = repo
            .map(|r| (r.dirty, r.files.len(), r.ahead, r.behind))
            .unwrap_or((false, 0, 0, 0));
        let remote_status = if ahead == 0 && behind == 0 {
            "已同步".to_string()
        } else {
            format!("领先 {} · 落后 {}", ahead, behind)
        };
        let local_status = if dirty {
            format!("{} 个待提交变更", file_count)
        } else {
            "工作区干净".to_string()
        };

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(rgb(0xffffff))
            .border_1()
            .border_color(rgb(0xe5e9e7))
            .overflow_hidden()
            .child(
                div()
                    .px_5()
                    .pt_3p5()
                    .pb_2p5()
                    .flex()
                    .items_start()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(rgb(0x8a9992)).child("REPOSITORY"))
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(rgb(0x1f2937))
                                    .child(repo_name),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_xs()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(rgb(0xf0f3f1))
                                            .text_color(rgb(0x2d3732))
                                            .child(branch.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_color(rgb(0x8a9992))
                                            .child(remote_status.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new("btn-fetch")
                                    .xsmall()
                                    .outline()
                                    .label("检查远端")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_repo_git_op("fetch", cx)
                                    })),
                            )
                            .child(
                                Button::new("btn-pull")
                                    .xsmall()
                                    .outline()
                                    .label("拉取")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_repo_git_op("pull", cx)
                                    })),
                            )
                            .child(
                                Button::new("btn-push")
                                    .xsmall()
                                    .primary()
                                    .label("推送")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_repo_git_op("push", cx)
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .px_5()
                    .h(px(36.))
                    .border_b_1()
                    .border_color(rgb(0xf0f3f1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("tab-diff")
                                    .xsmall()
                                    .when(self.detail_tab == DetailTab::Diff, |b| b.primary())
                                    .when(self.detail_tab != DetailTab::Diff, |b| b.ghost())
                                    .label("Diff")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.detail_tab = DetailTab::Diff;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tab-preview")
                                    .xsmall()
                                    .when(self.detail_tab == DetailTab::Preview, |b| b.primary())
                                    .when(self.detail_tab != DetailTab::Preview, |b| b.ghost())
                                    .label("文件预览")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.detail_tab = DetailTab::Preview;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tab-ai")
                                    .xsmall()
                                    .when(self.detail_tab == DetailTab::Ai, |b| b.primary())
                                    .when(self.detail_tab != DetailTab::Ai, |b| b.ghost())
                                    .label("✦ AI 总结")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.detail_tab = DetailTab::Ai;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("tab-term")
                                    .xsmall()
                                    .when(self.detail_tab == DetailTab::Terminal, |b| b.primary())
                                    .when(self.detail_tab != DetailTab::Terminal, |b| b.ghost())
                                    .label("命令行")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.detail_tab = DetailTab::Terminal;
                                        this.ensure_terminal_connected(cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(
                        self.detail_tab == DetailTab::Diff && self.file_detail.is_some(),
                        |row| {
                            row.child(
                                Button::new("toggle-diff-mode")
                                    .xsmall()
                                    .outline()
                                    .label(match self.diff_mode {
                                        DiffMode::Unified => "切换并排",
                                        DiffMode::Split => "切换统一",
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.diff_mode = match this.diff_mode {
                                            DiffMode::Unified => DiffMode::Split,
                                            DiffMode::Split => DiffMode::Unified,
                                        };
                                        cx.notify();
                                    })),
                            )
                        },
                    ),
            )
            .child(match self.detail_tab {
                DetailTab::Diff => {
                    if self.file_detail.is_none() {
                        self.render_overview_cards(branch, local_status, remote_status)
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .overflow_y_scrollbar()
                            .p_3()
                            .child(match self.diff_mode {
                                DiffMode::Unified => self.render_unified_diff(cx).into_any_element(),
                                DiffMode::Split => self.render_split_diff(cx).into_any_element(),
                            })
                            .into_any_element()
                    }
                }
                DetailTab::Preview => {
                    if self.file_detail.is_none() {
                        self.render_overview_cards(branch, local_status, remote_status)
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .overflow_y_scrollbar()
                            .p_3()
                            .child(self.render_file_preview(cx))
                            .into_any_element()
                    }
                }
                DetailTab::Ai => div()
                    .flex_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(self.render_ai_tab(cx))
                    .into_any_element(),
                DetailTab::Terminal => div()
                    .flex_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(self.render_terminal_tab(cx))
                    .into_any_element(),
            })
    }

    fn render_overview_cards(
        &self,
        branch: String,
        local_status: String,
        remote_status: String,
    ) -> impl IntoElement {
        let card = |title: &'static str, value: String| {
            div()
                .flex_1()
                .p_3p5()
                .rounded_lg()
                .bg(rgb(0xffffff))
                .border_1()
                .border_color(rgb(0xeaeceb))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(rgb(0x8a9992)).child(title))
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(rgb(0x1f2937))
                        .child(value),
                )
        };

        div()
            .flex_1()
            .p_5()
            .flex()
            .flex_col()
            .gap_3p5()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(card("当前分支", branch))
                    .child(card("本地状态", local_status))
                    .child(card("远端状态", remote_status)),
            )
            .child(
                div()
                    .px_3p5()
                    .py_2p5()
                    .rounded_md()
                    .bg(rgb(0xf4f6f5))
                    .text_xs()
                    .text_color(rgb(0x5f7068))
                    .child("选择左侧变更文件，可查看差异、预览内容和 AI 总结。"),
            )
    }

    fn render_unified_diff(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        if self.unified_diff.is_empty() {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("暂无可展示的 Diff 内容。");
        }

        div()
            .flex()
            .flex_col()
            .font_family("monospace")
            .text_xs()
            .children(self.unified_diff.iter().map(|line| {
                let (bg, fg, prefix) = diff_colors(line.kind, theme.foreground, theme.muted_foreground);
                let old_s = line
                    .old_line
                    .map(|n| format!("{n:>4}"))
                    .unwrap_or_else(|| "    ".to_string());
                let new_s = line
                    .new_line
                    .map(|n| format!("{n:>4}"))
                    .unwrap_or_else(|| "    ".to_string());
                div()
                    .w_full()
                    .px_2()
                    .py_0p5()
                    .when_some(bg, |el, c| el.bg(c))
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(76.))
                            .text_color(theme.muted_foreground)
                            .child(format!("{old_s} {new_s}")),
                    )
                    .child(div().flex_1().text_color(fg).child(format!("{prefix}{}", line.text)))
            }))
    }

    fn render_split_diff(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        if self.split_diff.is_empty() {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("暂无可展示的并排 Diff 内容。");
        }

        div()
            .flex()
            .flex_col()
            .font_family("monospace")
            .text_xs()
            .children(self.split_diff.iter().map(|row| {
                let (l_bg, l_fg, _) =
                    diff_colors(row.left_kind, theme.foreground, theme.muted_foreground);
                let (r_bg, r_fg, _) =
                    diff_colors(row.right_kind, theme.foreground, theme.muted_foreground);
                let l_num = row
                    .left_num
                    .map(|n| format!("{n:>4}"))
                    .unwrap_or_else(|| "    ".to_string());
                let r_num = row
                    .right_num
                    .map(|n| format!("{n:>4}"))
                    .unwrap_or_else(|| "    ".to_string());

                div()
                    .w_full()
                    .flex()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.35))
                    .child(
                        div()
                            .flex_1()
                            .px_2()
                            .py_0p5()
                            .border_r_1()
                            .border_color(theme.border)
                            .when_some(l_bg, |el, c| el.bg(c))
                            .flex()
                            .gap_2()
                            .child(div().w(px(36.)).text_color(theme.muted_foreground).child(l_num))
                            .child(div().flex_1().text_color(l_fg).child(row.left_text.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .px_2()
                            .py_0p5()
                            .when_some(r_bg, |el, c| el.bg(c))
                            .flex()
                            .gap_2()
                            .child(div().w(px(36.)).text_color(theme.muted_foreground).child(r_num))
                            .child(div().flex_1().text_color(r_fg).child(row.right_text.clone())),
                    )
            }))
    }

    fn render_file_preview(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let Some(detail) = &self.file_detail else {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("未选择文件。");
        };
        if detail.deleted {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("该文件已在工作区删除。");
        }
        if detail.binary {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("该文件为二进制或图片资源，请在 Diff / 原生查看器中打开。");
        }
        let is_markdown = detail.path.to_ascii_lowercase().ends_with(".md")
            || detail.path.to_ascii_lowercase().ends_with(".markdown");

        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(detail.truncated, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xd97706))
                        .child("提示：文件超过 512 KB，当前仅预览前段内容。"),
                )
            })
            .child(if is_markdown {
                TextView::markdown(("md-preview", self.file_req_seq), detail.preview.clone())
                    .selectable(true)
                    .into_any_element()
            } else {
                div()
                    .font_family("monospace")
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(detail.preview.clone())
                    .into_any_element()
            })
    }

    fn render_ai_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ai_input = self.ai_input.clone();

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("ai-scope-toggle")
                            .xsmall()
                            .outline()
                            .label(if self.ai_scope_all {
                                "范围：全部修改"
                            } else {
                                "范围：当前文件"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ai_scope_all = !this.ai_scope_all;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                Button::new("ai-quick-summary")
                                    .xsmall()
                                    .primary()
                                    .label("一键总结")
                                    .loading(self.ai_busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.send_ai_prompt(
                                            "请总结当前变更的核心改动、潜在风险和需要补充的测试点。"
                                                .to_string(),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("ai-clear")
                                    .xsmall()
                                    .ghost()
                                    .label("清空")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ai_messages.clear();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(self.ai_messages.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("点击「一键总结」或在下方输入问题，基于当前仓库 Diff 与 AI 讨论代码变更。"),
                        )
                    })
                    .children(self.ai_messages.iter().map(|msg| {
                        let is_user = msg.role == "user";
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(if is_user {
                                theme.accent
                            } else {
                                theme.secondary
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.muted_foreground)
                                    .child(if is_user { "你" } else { "AI 审查助手" }),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(msg.content.clone()),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.ai_input)))
                    .child(
                        Button::new("ai-send")
                            .small()
                            .primary()
                            .label("发送")
                            .loading(self.ai_busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let text = ai_input.read(cx).value().to_string();
                                ai_input.update(cx, |s, cx| s.set_value("", window, cx));
                                this.send_ai_prompt(text, cx);
                            })),
                    ),
            )
    }

    fn render_commit_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("已勾选 {} 个文件", self.selected_commit_files.len())),
                    )
                    .child(
                        Button::new("btn-ai-commit")
                            .xsmall()
                            .outline()
                            .label("AI 生成 Commit")
                            .loading(self.commit_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.generate_commit_message(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .child(Textarea::new(&self.commit_input).h_full()),
            )
            .child(
                Button::new("btn-do-commit")
                    .primary()
                    .label("确认提交选中文件")
                    .loading(self.commit_busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_commit(window, cx);
                    })),
            )
    }

    fn render_terminal_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let term_input = self.terminal_input.clone();

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if self.terminal.is_some() {
                                "PTY 已连接（每 3 秒自动同步仓库状态）"
                            } else {
                                "终端未连接"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                Button::new("term-ctrlc")
                                    .xsmall()
                                    .outline()
                                    .label("Ctrl+C")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        if let Some(session) = &this.terminal {
                                            session.send_input("\x03");
                                        }
                                    })),
                            )
                            .child(
                                Button::new("term-reconnect")
                                    .xsmall()
                                    .ghost()
                                    .label("重连")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reconnect_terminal(cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_y_scrollbar()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0x111827))
                    .font_family("monospace")
                    .text_xs()
                    .text_color(rgb(0xe5e7eb))
                    .child(if self.terminal_output.is_empty() {
                        "等待终端输出...".to_string()
                    } else {
                        self.terminal_output.clone()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.terminal_input)))
                    .child(
                        Button::new("term-send")
                            .small()
                            .primary()
                            .label("执行")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let cmd = term_input.read(cx).value().to_string();
                                term_input.update(cx, |s, cx| s.set_value("", window, cx));
                                if let Some(session) = &this.terminal {
                                    session.send_input(format!("{cmd}\n"));
                                }
                            })),
                    ),
            )
    }

    fn render_settings_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .w_full()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Base URL"))
                    .child(Input::new(&self.settings_base_url)),
            )
            .child(
                div()
                    .w(px(200.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child("模型名称"))
                    .child(Input::new(&self.settings_model)),
            )
            .child(
                div()
                    .w(px(220.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child("API Key"))
                    .child(Input::new(&self.settings_api_key).mask_toggle()),
            )
            .child(
                div()
                    .pt_4()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("btn-test-ai")
                            .small()
                            .outline()
                            .label("测试连接")
                            .on_click(cx.listener(|this, _, _, cx| this.test_ai_connection(cx))),
                    )
                    .child(
                        Button::new("btn-save-settings")
                            .small()
                            .primary()
                            .label("保存")
                            .on_click(cx.listener(|this, _, _, cx| this.save_settings(cx))),
                    ),
            )
    }

    fn render_statusbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .h(px(28.))
            .w_full()
            .px_3()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .child(
                div()
                    .text_color(if self.error_text.is_some() {
                        rgb(0xdc2626).into()
                    } else {
                        theme.muted_foreground
                    })
                    .child(
                        self.error_text
                            .clone()
                            .unwrap_or_else(|| self.status_text.clone()),
                    ),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(format!("Backend: {}", self.api.base_url())),
            )
    }
}

impl Render for MulitGitApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xf4f6f5))
            .text_color(theme.foreground)
            .child(self.render_titlebar(cx))
            .when(self.show_settings, |el| el.child(self.render_settings_bar(cx)))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .px_2p5()
                    .pb_2p5()
                    .overflow_hidden()
                    .child(
                        h_resizable("main-layout")
                            .child(
                                resizable_panel()
                                    .size(px(250.))
                                    .size_range(px(180.)..px(420.))
                                    .child(
                                        div()
                                            .size_full()
                                            .pr_1p5()
                                            .child(self.render_workspaces_pane(cx)),
                                    ),
                            )
                            .child(
                                resizable_panel()
                                    .size(px(330.))
                                    .size_range(px(240.)..px(520.))
                                    .child(
                                        div()
                                            .size_full()
                                            .px_1p5()
                                            .child(self.render_changes_pane(cx)),
                                    ),
                            )
                            .child(
                                resizable_panel().child(
                                    div()
                                        .size_full()
                                        .pl_1p5()
                                        .child(self.render_repository_pane(cx)),
                                ),
                            ),
                    ),
            )
            .when(self.error_text.is_some(), |el| el.child(self.render_statusbar(cx)))
    }
}

fn diff_colors(
    kind: DiffLineKind,
    default_fg: Hsla,
    muted_fg: Hsla,
) -> (Option<Hsla>, Hsla, &'static str) {
    match kind {
        DiffLineKind::Added => (
            Some(rgba(0x16a34a26).into()),
            rgb(0x15803d).into(),
            "+",
        ),
        DiffLineKind::Removed => (
            Some(rgba(0xdc262626).into()),
            rgb(0xb91c1c).into(),
            "-",
        ),
        DiffLineKind::Hunk => (
            Some(rgba(0x2563eb22).into()),
            rgb(0x1d4ed8).into(),
            "",
        ),
        DiffLineKind::Header => (None, muted_fg, ""),
        DiffLineKind::Context => (None, default_fg, " "),
    }
}

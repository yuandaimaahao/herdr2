//! Async `tab.new` worktree launches and the `worktree.trust_provider` host command.

use super::*;
use crate::model::Tab;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone)]
enum AsyncTabInsert {
    Space {
        space: String,
        space_name: String,
        tab: String,
        pane: String,
        tab_name: String,
        focus: bool,
        machine: Option<String>,
    },
    Tab {
        space: String,
        tab: String,
        pane: String,
        name: String,
        focus: bool,
    },
}

#[derive(Clone)]
struct AsyncTabLaunch {
    core: Arc<Core>,
    argv: Vec<String>,
    cwd: String,
    follow: bool,
    on: Option<String>,
    size: Option<(u16, u16)>,
    display: Value,
    worktree: String,
    worktree_name: Option<String>,
    labels: Value,
    stay: bool,
    zh: bool,
    retry: Value,
    insert: AsyncTabInsert,
    images: Vec<String>,
    image_task: Option<String>,
    label_state: String,
    folder_state: String,
    machine_state: Option<String>,
    worktree_name_state: Option<String>,
    started_ms: u64,
    toast_id: String,
}

impl AsyncTabLaunch {
    fn run(self) -> Result<(String, String), String> {
        let AsyncTabLaunch {
            core,
            argv,
            cwd,
            follow,
            on,
            size,
            display,
            worktree,
            worktree_name,
            labels,
            stay,
            zh,
            ..
        } = self;
        let run_once = |folder: Option<String>| -> anyhow::Result<(String, Option<String>)> {
            match core.run_ext(
                argv.clone(),
                folder.clone(),
                labels.clone(),
                on.as_deref(),
                size,
                display.clone(),
                Some(&worktree),
                worktree_name.as_deref(),
            ) {
                // A start on a machine without `sh` (Windows): in its PowerShell, or as given.
                Err(e)
                    if on.is_some()
                        && argv.first().map(String::as_str) == Some("sh")
                        && format!("{e:#}").contains("not found") =>
                {
                    let argv = if stay {
                        AppWindow::powershell_argv(&argv)
                    } else {
                        argv.get(4..).unwrap_or_default().to_vec()
                    };
                    core.run_ext(
                        argv,
                        folder,
                        labels.clone(),
                        on.as_deref(),
                        size,
                        display.clone(),
                        Some(&worktree),
                        worktree_name.as_deref(),
                    )
                }
                r => r,
            }
        };
        let mut folder = cwd;
        let mut result = run_once(Some(folder.clone()).filter(|f| !f.is_empty()));
        if let Err(e) = &result
            && follow
            && !folder.is_empty()
            && crate::hc::error_kind(e) == Some("spawn_failed")
            && !format!("{e:#}").contains("the holder did not answer")
        {
            folder = if on.is_some() { String::new() } else { home() };
            result = run_once(Some(folder.clone()).filter(|f| !f.is_empty()));
        }
        match result {
            Ok((addr, actual)) => Ok((
                addr,
                actual.filter(|s| !s.trim().is_empty()).unwrap_or(folder),
            )),
            Err(e) => Err(super::shell_probe::format_terminal_spawn_error(
                &argv,
                on.as_deref(),
                &format!("{e:#}"),
                zh,
            )),
        }
    }
}

impl AppWindow {
    pub(super) fn dispatch_tab_new(
        &mut self,
        a: &Value,
        person: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(focus) = Self::focus(a) else {
            return self.fail("tab.new focus is true or false");
        };
        let worktree = match worktrees::parse_tab_worktree(a) {
            Ok(w) => w,
            Err(e) => return self.fail(e),
        };
        let name = Self::arg(a, "name").unwrap_or_default();
        let acp = a.get("acp").and_then(Value::as_bool) == Some(true);
        // New tabs always open in the terminal view; legacy `conversation` and
        // `processing` values normalize to `terminal`, never setting `herdr.view`.
        let requested_view = Self::arg(a, "view").map(|v| v.trim().to_ascii_lowercase());
        match requested_view.as_deref() {
            None | Some("terminal" | "conversation" | "processing") => {}
            Some(_) => {
                return self.fail(
                    "tab.new view is \"terminal\" or legacy \"conversation\"/\"processing\" (all open the terminal view)",
                );
            }
        }
        let shell = Self::owned(a, "shell");
        let model = Self::arg(a, "model");
        let effort = Self::arg(a, "effort");
        let images: Vec<String> = a
            .get("images")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let inline_task = images.is_empty().then(|| Self::arg(a, "task")).flatten();
        let mod_name = Self::owned(a, "mod");
        if mod_name.is_none() && !acp && matches!(worktree.mode.as_deref(), Some("always" | "auto"))
        {
            let argv = Self::argv(a).map(|cmd| apply_cli_agent_flags(cmd, model, effort));
            let full_task = Self::owned(a, "task");
            let launch = match self.prepare_worktree_tab_launch(
                a,
                person,
                focus,
                &worktree,
                name,
                shell,
                inline_task,
                argv,
                images,
                full_task,
                window,
            ) {
                Ok(launch) => launch,
                Err(error) => return self.fail(error),
            };
            self.start_async_worktree_tab_new(launch, window, cx);
            return;
        }
        let r = match mod_name {
            Some(m) => self.new_mod_tab(
                Self::owned(a, "space"),
                name,
                m,
                a.get("props").cloned().unwrap_or(Value::Null),
                focus,
            ),
            None if acp => {
                let Some(agent) = Self::owned(a, "agent") else {
                    return self.fail("tab.new acp needs agent");
                };
                self.new_acp_tab(
                    Self::owned(a, "space"),
                    name,
                    Self::owned(a, "folder"),
                    &agent,
                    inline_task,
                    model,
                    effort,
                    worktree,
                    focus,
                    window,
                    cx,
                )
            }
            // A person's new tab with no space open starts one, as space.new does.
            None if person && a.get("space").is_none() && self.model.active_space().is_none() => {
                let argv = Self::argv(a).map(|cmd| apply_cli_agent_flags(cmd, model, effort));
                self.new_space(
                    "",
                    Self::owned(a, "folder"),
                    Some(name),
                    argv,
                    inline_task,
                    None,
                    shell,
                    worktree,
                    focus,
                    window,
                )
            }
            None => {
                let argv = Self::argv(a).map(|cmd| apply_cli_agent_flags(cmd, model, effort));
                self.new_tab(
                    Self::owned(a, "space"),
                    name,
                    Self::owned(a, "folder"),
                    argv,
                    inline_task,
                    shell,
                    worktree,
                    focus,
                    window,
                )
            }
        };
        if !images.is_empty()
            && let Ok(ref created) = r
            && let Some(addr) = created["terminal"].as_str()
        {
            Self::spawn_initial_send_with_images(addr.to_owned(), Self::owned(a, "task"), images);
        }
        self.answer(r);
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_worktree_tab_launch(
        &mut self,
        a: &Value,
        person: bool,
        focus: bool,
        worktree: &worktrees::TabWorktree,
        name: &str,
        shell: Option<String>,
        inline_task: Option<&str>,
        argv: Option<Vec<String>>,
        images: Vec<String>,
        full_task: Option<String>,
        window: &Window,
    ) -> Result<AsyncTabLaunch, String> {
        let create_space =
            person && a.get("space").is_none() && self.model.active_space().is_none();
        let space_arg = Self::owned(a, "space");
        let folder_arg = Self::owned(a, "folder");
        let (insert, on, folder, follow, ctx) = if create_space {
            let follow = folder_arg.is_none();
            let folder = normalize_requested_folder(folder_arg, None)
                .or_else(|| self.worktree_base_for(worktree, None, None))
                .unwrap_or_else(home);
            let space = self.model.fresh_id_on("sp", None);
            let ctx = self.model.fresh_id_on("tb", None);
            let pane = self.model.fresh_id_on("p", None);
            let insert = AsyncTabInsert::Space {
                space,
                space_name: String::new(),
                tab: ctx.clone(),
                pane,
                tab_name: name.to_owned(),
                focus,
                machine: None,
            };
            (insert, None, folder, follow, ctx)
        } else {
            let space = space_arg
                .or_else(|| self.model.active_space().map(|p| p.id.clone()))
                .ok_or_else(|| "no space yet: make one first (space.new)".to_string())?;
            if self.model.space(&space).is_none() {
                return Err(format!("no space {space:?}"));
            }
            let on = self.machine_of(&space);
            let follow = folder_arg.is_none();
            let folder = normalize_requested_folder(folder_arg, on.as_deref())
                .or_else(|| self.worktree_base_for(worktree, Some(&space), on.as_deref()))
                .unwrap_or_else(|| self.folder_for(&space));
            let ctx = self.model.fresh_id_on("tb", on.as_deref());
            let pane = self.model.fresh_id_on("p", on.as_deref());
            let insert = AsyncTabInsert::Tab {
                space,
                tab: ctx.clone(),
                pane,
                name: name.to_owned(),
                focus,
            };
            (insert, on, folder, follow, ctx)
        };
        self.require_document(on.as_deref())?;
        let pane_for_size = match &insert {
            AsyncTabInsert::Space { pane, .. } | AsyncTabInsert::Tab { pane, .. } => pane.clone(),
        };
        let size = self.initial_size(
            &Tab::new(&ctx, "", &pane_for_size, "").root,
            &pane_for_size,
            window,
        );
        let final_argv =
            Self::agent_argv(argv.clone(), inline_task, shell.as_deref(), on.as_deref())
                .or(argv)
                .or_else(|| Self::resolve_local_shell_argv(shell.as_deref(), on.as_deref()))
                .unwrap_or_default();
        let space_for_labels = match &insert {
            AsyncTabInsert::Space { space, .. } | AsyncTabInsert::Tab { space, .. } => {
                space.clone()
            }
        };
        let local_space = crate::mirror::local(&space_for_labels, on.as_deref()).to_owned();
        let labels = json!({
            "herdr.space": local_space,
            "herdr.owner_space": local_space,
            "herdr.tab": crate::mirror::local(&ctx, on.as_deref()),
            "herdr.seen": "0",
        });
        let label_state = if !name.trim().is_empty() {
            name.trim().to_owned()
        } else if let Some(wt) = worktree
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            wt.to_owned()
        } else if !folder.is_empty() {
            folder.clone()
        } else {
            "worktree".to_owned()
        };
        Ok(AsyncTabLaunch {
            core: self.core.clone(),
            argv: final_argv,
            cwd: folder.clone(),
            follow,
            on: on.clone(),
            size,
            display: crate::terminal::initial_display(window),
            worktree: worktree.mode.clone().unwrap_or_else(|| "always".into()),
            worktree_name: worktree.name.clone(),
            labels,
            stay: true,
            zh: self.person.language == settings::Language::ZhCn,
            retry: json!({ "name": "tab.new", "args": a }),
            insert,
            images,
            image_task: full_task,
            label_state,
            folder_state: folder,
            machine_state: on.clone(),
            worktree_name_state: worktree.name.clone(),
            started_ms: crate::model::now_ms(),
            toast_id: String::new(),
        })
    }

    fn start_async_worktree_tab_new(
        &mut self,
        mut launch: AsyncTabLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let toast_id = mods::new_overlay_id();
        let title = if launch.zh {
            "正在创建 Worktree…"
        } else {
            "Creating worktree…"
        };
        let body = if let Some(machine) = launch.machine_state.as_deref().filter(|m| !m.is_empty())
        {
            format!("{} · {machine}", launch.folder_state)
        } else {
            launch.label_state.clone()
        };
        mods::set_shared(
            "worktree.creating".into(),
            json!({
                "active": true,
                "label": launch.label_state,
                "folder": launch.folder_state,
                "worktree_name": launch.worktree_name_state,
                "machine": launch.machine_state,
                "started_ms": launch.started_ms,
            }),
        );
        self.open_overlay(
            toast_id.clone(),
            json!({
                "kind": "toast",
                "notification": {
                    "title": title,
                    "body": body,
                    "level": "info",
                    "timeout": 600000,
                },
            }),
            window,
            cx,
        );
        launch.toast_id = toast_id;
        let generation = self.core_generation;
        let background = launch.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { background.run() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if generation != this.core_generation || this.draining {
                    return;
                }
                mods::set_shared("worktree.creating".into(), Value::Null);
                this.close_overlay(&launch.toast_id, window, cx);
                match result {
                    Ok((addr, cwd)) => {
                        this.born.borrow_mut().insert(addr.clone(), Instant::now());
                        if !cwd.is_empty() {
                            this.cwds.insert(addr.clone(), cwd.clone());
                        }
                        match &launch.insert {
                            AsyncTabInsert::Space {
                                space,
                                space_name,
                                tab,
                                pane,
                                tab_name,
                                focus,
                                machine,
                            } => {
                                let tab = Tab::new(tab, tab_name.trim(), pane, &addr);
                                if *focus {
                                    this.model.add_space(space, space_name.trim(), &cwd, tab);
                                } else {
                                    this.model.add_space_unshown(
                                        space,
                                        space_name.trim(),
                                        &cwd,
                                        tab,
                                    );
                                }
                                if let Some(p) = this.model.space_mut(space) {
                                    p.machine = machine.clone();
                                }
                            }
                            AsyncTabInsert::Tab {
                                space,
                                tab,
                                pane,
                                name,
                                focus,
                            } => {
                                let tab = Tab::new(tab, name.trim(), pane, &addr);
                                this.add_new_tab(space, tab, *focus);
                            }
                        }
                        if !launch.images.is_empty() {
                            Self::spawn_initial_send_with_images(
                                addr,
                                launch.image_task.clone(),
                                launch.images.clone(),
                            );
                        }
                        this.save();
                        this.sync(window, cx);
                        cx.notify();
                    }
                    Err(err_msg) => {
                        tracing::warn!("tab.new worktree failed: {err_msg}");
                        if let Some(info) = Self::parse_worktree_blocked_error(&err_msg) {
                            this.open_worktree_blocked_dialog_with_retry(
                                "",
                                &info,
                                launch.on.as_deref(),
                                Some(&launch.retry),
                                window,
                                cx,
                            );
                        } else {
                            this.command_error("tab.new", &err_msg, window, cx);
                        }
                        this.sync(window, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn trust_provider_command(
        &mut self,
        a: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = Self::owned(a, "path")
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
        else {
            return self.fail("worktree.trust_provider needs path");
        };
        let on = Self::owned(a, "on")
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty());
        let retry = a.get("retry").cloned().filter(|v| v.is_object());
        let core = self.core.clone();
        let generation = self.core_generation;
        let zh = self.person.language == settings::Language::ZhCn;
        let on_for_ui = on.clone();
        let retry_for_ui = retry;
        let path_for_ui = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { core.worktree_providers_add(&path, on.as_deref()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if generation != this.core_generation || this.draining {
                    return;
                }
                match res {
                    Ok(v) => {
                        let added = v["addedPath"].as_str().unwrap_or(&path_for_ui).to_owned();
                        let already = v["alreadyPresent"].as_bool() == Some(true);
                        let host = on_for_ui.as_deref().filter(|m| !m.is_empty());
                        let body = host.map_or_else(|| added.clone(), |m| format!("{added} @ {m}"));
                        let title = if zh {
                            if already {
                                "已在 Workspace Provider 白名单中"
                            } else {
                                "已加入 Workspace Provider 白名单"
                            }
                        } else if already {
                            "Workspace provider already authorized"
                        } else {
                            "Workspace provider authorized"
                        };
                        this.open_overlay(
                            mods::new_overlay_id(),
                            json!({
                                "kind": "toast",
                                "notification": { "title": title, "body": body, "level": "success" }
                            }),
                            window,
                            cx,
                        );
                        if let Some(retry) = retry_for_ui
                            && let Some(name) =
                                retry.get("name").and_then(Value::as_str).map(str::to_owned)
                        {
                            let args = retry.get("args").cloned().unwrap_or_else(|| json!({}));
                            this.run(&name, args, window, cx);
                        }
                        this.sync(window, cx);
                        cx.notify();
                    }
                    Err(e) => {
                        let err_msg = format!("{e:#}");
                        tracing::warn!("worktree.trust_provider failed: {err_msg}");
                        this.command_error("worktree.trust_provider", &err_msg, window, cx);
                        this.sync(window, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

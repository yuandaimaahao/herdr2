//! Pane splitting (`ratio`, `before`, `focus`, `keep_open`) and `terminal.open` helpers.

use super::*;

pub(super) fn parse_split_dir(dir: Option<&str>) -> Result<(Axis, bool), String> {
    match dir {
        Some("right") => Ok((Axis::Row, false)),
        Some("left") => Ok((Axis::Row, true)),
        Some("down" | "below") => Ok((Axis::Column, false)),
        Some("up" | "above") => Ok((Axis::Column, true)),
        other => Err(format!(
            "direction is \"right\", \"down\", \"left\" or \"up\", not {other:?}"
        )),
    }
}

pub(super) fn parse_opt_ratio(cmd_name: &str, args: &Value) -> Result<Option<f32>, String> {
    let Some(v) = args.get("ratio").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(n) = v.as_f64() else {
        return Err(format!(
            "{cmd_name}: ratio must be a number between 5 and 95"
        ));
    };
    if !n.is_finite() || !(5.0..=95.0).contains(&n) {
        return Err(format!(
            "{cmd_name}: ratio must be between 5 and 95, got {n}"
        ));
    }
    Ok(Some(n as f32))
}

impl AppWindow {
    pub(super) fn has_keep_open_label(&self, addr: &str) -> bool {
        !self.closing_terminals.contains_key(addr)
            && self
                .live
                .get(addr)
                .and_then(|r| r.pointer("/labels/herdr.keep_open"))
                .and_then(Value::as_str)
                == Some("1")
    }

    pub(super) fn handle_pane_split(&mut self, a: &Value, window: &Window) {
        let (axis, before) = match parse_split_dir(Self::arg(a, "direction")) {
            Ok(v) => v,
            Err(msg) => return self.fail(format!("pane.split {msg}")),
        };
        let ratio = match parse_opt_ratio("pane.split", a) {
            Ok(r) => r,
            Err(msg) => return self.fail(msg),
        };
        let focus = a.get("focus").and_then(Value::as_bool).unwrap_or(true);
        let keep_open = a.get("keep_open").and_then(Value::as_bool).unwrap_or(false);
        let r = match Self::owned(a, "mod") {
            Some(name) => self.split_mod(
                Self::owned(a, "pane"),
                axis,
                before,
                ratio,
                focus,
                name,
                a.get("props").cloned().unwrap_or(Value::Null),
            ),
            None => self.split(
                Self::owned(a, "pane"),
                axis,
                before,
                ratio,
                focus,
                keep_open,
                Self::argv(a),
                Self::owned(a, "folder"),
                Self::owned(a, "shell"),
                window,
            ),
        };
        self.answer(r);
    }

    pub(super) fn handle_terminal_open(&mut self, a: &Value, window: &Window) {
        let argv = Self::argv(a);
        let shell = Self::owned(a, "shell");
        let ratio = match parse_opt_ratio("terminal.open", a) {
            Ok(r) => r,
            Err(msg) => return self.fail(msg),
        };
        let focus = a.get("focus").and_then(Value::as_bool).unwrap_or(true);
        let keep_open = a.get("keep_open").and_then(Value::as_bool).unwrap_or(false);
        let one_shot = a.get("one_shot").and_then(Value::as_bool).unwrap_or(false);
        let place = Self::arg(a, "place").unwrap_or("tab");
        let r = if place == "tab" {
            if ratio.is_some() {
                return self.fail("terminal.open ratio requires a split place (\"right\", \"down\", \"left\", or \"up\")");
            }
            let name = Self::owned(a, "name")
                .or_else(|| {
                    argv.as_ref()
                        .and_then(|v| v.first())
                        .map(|p| p.rsplit('/').next().unwrap_or(p).to_owned())
                })
                .or_else(|| {
                    shell
                        .as_deref()
                        .filter(|s| {
                            !s.is_empty()
                                && !s.eq_ignore_ascii_case("auto")
                                && !s.eq_ignore_ascii_case("none")
                        })
                        .map(|s| match s.to_ascii_lowercase().as_str() {
                            "powershell" => "PowerShell".to_owned(),
                            "pwsh" => "PowerShell 7".to_owned(),
                            "git-bash" => "Git Bash".to_owned(),
                            "cmd" => "CMD".to_owned(),
                            _ => s.to_owned(),
                        })
                })
                .unwrap_or_else(|| "shell".into());
            self.new_tab_ext(
                None,
                &name,
                Self::owned(a, "folder"),
                argv,
                None,
                shell,
                focus,
                one_shot,
                keep_open,
                worktrees::TabWorktree::default(),
                window,
            )
        } else {
            let (axis, before) = match parse_split_dir(Some(place)) {
                Ok(v) => v,
                Err(msg) => return self.fail(format!("terminal.open {msg}")),
            };
            self.split(
                Self::owned(a, "pane"),
                axis,
                before,
                ratio,
                focus,
                keep_open,
                argv,
                Self::owned(a, "folder"),
                shell,
                window,
            )
        };
        self.answer(r);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_tab_ext(
        &mut self,
        space: Option<String>,
        name: &str,
        folder: Option<String>,
        argv: Option<Vec<String>>,
        task: Option<&str>,
        shell: Option<String>,
        focus: bool,
        one_shot: bool,
        keep_open: bool,
        worktree: worktrees::TabWorktree,
        window: &Window,
    ) -> Result<Value, String> {
        let space = space
            .or_else(|| self.model.active_space().map(|p| p.id.clone()))
            .ok_or("no space yet: make one first (space.new)")?;
        if self.model.space(&space).is_none() {
            return Err(format!("no space {space:?}"));
        }
        let follow = folder.is_none();
        let on = self.machine_of(&space);
        let folder = normalize_requested_folder(folder, on.as_deref())
            .or_else(|| worktree.mode.as_ref().and_then(|_| self.worktree_base_folder(Some(&space), on.as_deref())))
            .unwrap_or_else(|| self.folder_for(&space));
        let (ctx, pane) = (
            self.model.fresh_id_on("tb", on.as_deref()),
            self.model.fresh_id_on("p", on.as_deref()),
        );
        let size = self.initial_size(&Tab::new(&ctx, "", &pane, "").root, &pane, window);
        let stay = !one_shot;
        let argv = if one_shot {
            argv.filter(|a| !a.is_empty())
                .map(|a| Self::split_argv(a, shell.as_deref(), on.as_deref()))
                .or_else(|| Self::resolve_local_shell_argv(shell.as_deref(), on.as_deref()))
        } else {
            Self::agent_argv(argv.clone(), task, shell.as_deref(), on.as_deref())
                .or(argv)
                .or_else(|| Self::resolve_local_shell_argv(shell.as_deref(), on.as_deref()))
        };
        let (addr, _) = self.spawn_ext(
            argv,
            stay,
            keep_open,
            folder,
            follow,
            &space,
            &ctx,
            on.as_deref(),
            size,
            worktree.mode.as_deref(),
            worktree.name.as_deref(),
            window,
        )?;
        self.add_new_tab(&space, Tab::new(&ctx, name.trim(), &pane, &addr), focus);
        Ok(json!({ "space": space, "tab": ctx, "terminal": addr }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn split(
        &mut self,
        pane: Option<String>,
        axis: Axis,
        before: bool,
        ratio: Option<f32>,
        focus: bool,
        keep_open: bool,
        argv: Option<Vec<String>>,
        folder: Option<String>,
        shell: Option<String>,
        window: &Window,
    ) -> Result<Value, String> {
        let target = pane
            .or_else(|| self.model.focused_pane())
            .ok_or("no pane to split")?;
        let (Some(p), Some(c)) = (self.model.space_of(&target), self.model.tab_of(&target)) else {
            return Err(format!("no pane {target:?}"));
        };
        let (space, ctx, fallback) = (p.id.clone(), c.id.clone(), p.folder.clone());
        let target_addr = self.model.any_address_of(&target);
        let follow = folder.is_none();
        let on = target_addr
            .as_ref()
            .and_then(|a| a.split_once('/').map(|(m, _)| m.to_owned()))
            .or_else(|| self.machine_of(&space));
        let cwd = normalize_requested_folder(folder, on.as_deref()).unwrap_or_else(|| {
            target_addr
                .as_ref()
                .and_then(|a| {
                    self.cwds.get(a).cloned().or_else(|| {
                        self.live
                            .get(a)
                            .and_then(|r| r.get("cwd"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                })
                .unwrap_or(fallback)
        });
        let new = self.model.fresh_id_on("p", on.as_deref());
        let mut root = self.model.tab(&ctx).expect("target tab").root.clone();
        root.split_opts(
            &target,
            axis,
            Node::block(
                new.clone(),
                Content::Terminal {
                    terminal: String::new(),
                },
            ),
            "initial-size".into(),
            ratio,
            before,
        );
        let size = self
            .model
            .active_tab()
            .filter(|tab| tab.id == ctx)
            .and_then(|_| self.initial_size(&root, &new, window));
        let argv = argv
            .filter(|a| !a.is_empty())
            .map(|a| Self::split_argv(a, shell.as_deref(), on.as_deref()))
            .or_else(|| Self::resolve_local_shell_argv(shell.as_deref(), on.as_deref()));
        let (addr, _) = self.spawn_ext(
            argv,
            false,
            keep_open,
            cwd,
            follow,
            &space,
            &ctx,
            on.as_deref(),
            size,
            None,
            None,
            window,
        )?;
        self.model.split_with_opts(
            &target,
            axis,
            Node::block(
                new.clone(),
                Content::Terminal {
                    terminal: addr.clone(),
                },
            ),
            ratio,
            before,
            focus,
        );
        Ok(json!({ "pane": new, "terminal": addr }))
    }

    /// A mod as a pane beside the target (a viewer next to the shell).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn split_mod(
        &mut self,
        pane: Option<String>,
        axis: Axis,
        before: bool,
        ratio: Option<f32>,
        focus: bool,
        name: String,
        props: Value,
    ) -> Result<Value, String> {
        let target = pane
            .or_else(|| self.model.focused_pane())
            .ok_or("no pane to split")?;
        if self.model.tab_of(&target).is_none() {
            return Err(format!("no pane {target:?}"));
        }
        if !self.folders.contains_key(&name) {
            return Err(format!("no mod {name:?} in mods/"));
        }
        let machine = self.model.space_of(&target).and_then(|s| s.machine.clone());
        self.require_document(machine.as_deref())?;
        let new = self.model.fresh_id_on("p", machine.as_deref());
        self.model.split_with_opts(
            &target,
            axis,
            Node::block(new.clone(), Content::Mod { name, props }),
            ratio,
            before,
            focus,
        );
        Ok(json!({ "pane": new }))
    }
}

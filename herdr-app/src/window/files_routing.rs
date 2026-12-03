use super::*;

impl AppWindow {
    pub(super) fn normalize_local_path(trimmed: &str, base_cwd: Option<&str>) -> std::path::PathBuf {
        let trimmed = if trimmed.len() >= 4
            && trimmed.as_bytes()[0] == b'/'
            && trimmed.as_bytes()[1].is_ascii_alphabetic()
            && trimmed.as_bytes()[2] == b':'
            && matches!(trimmed.as_bytes()[3], b'/' | b'\\')
        {
            &trimmed[1..]
        } else {
            trimmed
        };
        let expanded = match std::env::home_dir() {
            Some(home) => herdr_proto::paths::expand_user_path(trimmed, &home),
            None => std::path::PathBuf::from(trimmed),
        };
        let joined = if expanded.is_absolute() {
            expanded
        } else if let Some(base) = base_cwd {
            std::path::Path::new(base).join(expanded)
        } else {
            expanded
        };
        let mut normalized = std::path::PathBuf::new();
        for comp in joined.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    normalized.pop();
                }
                other => normalized.push(other),
            }
        }
        normalized
    }

    pub(super) fn resolve_files_target_context(&self, on: Option<&str>, cwd: Option<&str>) -> (Option<String>, Option<String>) {
        let active_space = self.model.active_space();
        let effective_on = on
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| active_space.and_then(|s| s.machine.clone()));
        let base_cwd = cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.focused_pane
                    .as_deref()
                    .and_then(|pid| self.terms.get(pid))
                    .and_then(|t| self.cwds.get(&t.address).cloned())
            })
            .or_else(|| active_space.map(|s| s.folder.clone()));
        (effective_on, base_cwd)
    }

    pub(super) fn resolve_local_file_path(
        &self,
        raw_path: &str,
        on: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<std::path::PathBuf, String> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err("path is required".to_string());
        }
        let (effective_on, base_cwd) = self.resolve_files_target_context(on, cwd);
        if effective_on.is_some() {
            return Err("only local paths can be opened externally".to_string());
        }
        Ok(Self::normalize_local_path(trimmed, base_cwd.as_deref()))
    }

    pub(super) fn files_panel_visible(&self) -> bool {
        self.chrome.visible_blocks().iter().any(|n| n.id == "files")
    }

    pub(super) fn show_files_panel_or_overlay(
        &mut self,
        command: &str,
        overlay_props: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chrome.find("files").is_some() {
            let mut layout_changed = false;
            let already_files = self.chrome.find("panel-body").is_some_and(|n| {
                matches!(&n.kind, crate::layout::Kind::Stack { active, .. } if active.as_deref() == Some("files"))
            });
            if !already_files && self.chrome.select("panel-body", "files") {
                self.side_panel_auto_hidden = false;
                layout_changed = true;
            }
            if let Some(panel) = self.chrome.find_mut("panel")
                && panel.hidden
            {
                panel.hidden = false;
                self.side_panel_auto_hidden = false;
                layout_changed = true;
            }
            let files_mounted = self.copies.contains_key("files");
            if layout_changed || !files_mounted {
                self.sync(window, cx);
            }
            // Wake the mounted Files mod immediately via its async nextCommand() loop.
            // If no listener accepted it, refresh only the `files` copy so its render()
            // schedules deferred consume*Request() without refreshing every mod.
            if !mods::send_command("files", command) {
                self.refresh_mod_slot("files", cx);
            }
        } else {
            let already_open = self.overlays.iter().any(|o| o.id == "files-preview")
                && self.copies.contains_key("overlay:files-preview");
            if already_open {
                if !mods::send_command("files", command) {
                    self.refresh_mod_slot("overlay:files-preview", cx);
                }
            } else {
                self.open_overlay(
                    "files-preview".to_string(),
                    json!({
                        "kind": "window",
                        "key": "files-preview",
                        "resizable": true,
                        "width": 720,
                        "height": 640,
                        "mod": "files",
                        "props": overlay_props,
                    }),
                    window,
                    cx,
                );
            }
        }
    }

    pub(super) fn request_create_in_files_panel(
        &mut self,
        kind: &str,
        parent: Option<&str>,
        name: Option<&str>,
        on: Option<&str>,
        cwd: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (effective_on, base_cwd) = self.resolve_files_target_context(on, cwd);
        let existing_seq = mods::shared("files.create_request")
            .and_then(|v| v.get("seq").and_then(Value::as_u64))
            .unwrap_or(0);
        self.file_create_seq = self.file_create_seq.max(existing_seq).wrapping_add(1).max(1);
        mods::set_shared_ephemeral(
            "files.create_request".to_string(),
            json!({
                "seq": self.file_create_seq,
                "kind": kind,
                "parent": parent,
                "name": name,
                "on": effective_on,
                "cwd": base_cwd,
            }),
        );
        self.show_files_panel_or_overlay(
            "create_request",
            json!({
                "create": {
                    "kind": kind,
                    "parent": parent,
                    "name": name,
                    "on": effective_on,
                    "cwd": base_cwd,
                }
            }),
            window,
            cx,
        );
    }

    pub(super) fn request_rename_in_files_panel(
        &mut self,
        path: Option<&str>,
        name: Option<&str>,
        on: Option<&str>,
        cwd: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (effective_on, base_cwd) = self.resolve_files_target_context(on, cwd);
        let existing_seq = mods::shared("files.rename_request")
            .and_then(|v| v.get("seq").and_then(Value::as_u64))
            .unwrap_or(0);
        self.file_rename_seq = self.file_rename_seq.max(existing_seq).wrapping_add(1).max(1);
        mods::set_shared_ephemeral(
            "files.rename_request".to_string(),
            json!({
                "seq": self.file_rename_seq,
                "path": path,
                "name": name,
                "on": effective_on,
                "cwd": base_cwd,
            }),
        );
        self.show_files_panel_or_overlay(
            "rename_request",
            json!({
                "rename": {
                    "path": path,
                    "name": name,
                    "on": effective_on,
                    "cwd": base_cwd,
                }
            }),
            window,
            cx,
        );
    }

    pub(super) fn request_delete_in_files_panel(
        &mut self,
        path: &str,
        is_dir: bool,
        confirmed: bool,
        on: Option<&str>,
        cwd: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (effective_on, base_cwd) = self.resolve_files_target_context(on, cwd);
        if !confirmed {
            let zh = settings::get().language == settings::Language::ZhCn;
            let base_name = std::path::Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(path);
            let title = if is_dir {
                if zh { format!("删除文件夹「{base_name}」？") } else { format!("Delete folder \"{base_name}\"?") }
            } else if zh {
                format!("删除文件「{base_name}」？")
            } else {
                format!("Delete file \"{base_name}\"?")
            };
            let detail = if is_dir {
                if zh {
                    format!("将永久删除该文件夹及其中的所有内容，此操作无法撤销：\n{path}")
                } else {
                    format!("This will permanently delete the folder and all of its contents. This cannot be undone:\n{path}")
                }
            } else if zh {
                format!("将永久删除该文件，此操作无法撤销：\n{path}")
            } else {
                format!("This will permanently delete the file. This cannot be undone:\n{path}")
            };
            let spec = json!({
                "mod": "confirm",
                "kind": "dialog",
                "width": 440,
                "props": {
                    "title": title,
                    "detail": detail,
                    "confirmLabel": if zh { "确认删除" } else { "Delete" },
                    "confirmDanger": true,
                    "command": {
                        "name": "files.delete",
                        "args": {
                            "path": path,
                            "dir": is_dir,
                            "confirmed": true,
                            "on": effective_on,
                            "cwd": base_cwd,
                        }
                    }
                }
            });
            self.open_overlay(mods::new_overlay_id(), spec, window, cx);
            return;
        }
        let existing_seq = mods::shared("files.delete_request")
            .and_then(|v| v.get("seq").and_then(Value::as_u64))
            .unwrap_or(0);
        self.file_delete_seq = self.file_delete_seq.max(existing_seq).wrapping_add(1).max(1);
        mods::set_shared_ephemeral(
            "files.delete_request".to_string(),
            json!({
                "seq": self.file_delete_seq,
                "path": path,
                "dir": is_dir,
                "on": effective_on,
                "cwd": base_cwd,
            }),
        );
        self.show_files_panel_or_overlay(
            "delete_request",
            json!({
                "delete": {
                    "path": path,
                    "dir": is_dir,
                    "on": effective_on,
                    "cwd": base_cwd,
                }
            }),
            window,
            cx,
        );
    }

    pub(super) fn open_file_in_panel(
        &mut self,
        raw_path: &str,
        line: Option<u32>,
        end_line: Option<u32>,
        on: Option<&str>,
        cwd: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = raw_path.trim();
        let trimmed = if trimmed.len() >= 4
            && trimmed.as_bytes()[0] == b'/'
            && trimmed.as_bytes()[1].is_ascii_alphabetic()
            && trimmed.as_bytes()[2] == b':'
            && matches!(trimmed.as_bytes()[3], b'/' | b'\\')
        {
            &trimmed[1..]
        } else {
            trimmed
        };
        if trimmed.is_empty() {
            return;
        }
        let (effective_on, base_cwd) = self.resolve_files_target_context(on, cwd);

        let resolved = if effective_on.is_none() {
            let normalized = Self::normalize_local_path(trimmed, base_cwd.as_deref());
            if normalized.is_dir() {
                crate::links::open(&crate::links::Target::File(normalized));
                return;
            }
            normalized.to_string_lossy().into_owned()
        } else if trimmed.starts_with('/')
            || trimmed.starts_with("~/")
            || trimmed == "~"
            || (trimmed.len() >= 3
                && trimmed.as_bytes()[0].is_ascii_alphabetic()
                && trimmed.as_bytes()[1] == b':'
                && matches!(trimmed.as_bytes()[2], b'/' | b'\\'))
        {
            trimmed.to_owned()
        } else if let Some(ref base) = base_cwd {
            format!("{}/{}", base.trim_end_matches('/'), trimmed.trim_start_matches("./"))
        } else {
            trimmed.to_owned()
        };

        let existing_seq = mods::shared("files.open_request")
            .and_then(|v| v.get("seq").and_then(Value::as_u64))
            .unwrap_or(0);
        self.file_open_seq = self.file_open_seq.max(existing_seq).wrapping_add(1).max(1);
        mods::set_shared_ephemeral(
            "files.open_request".to_string(),
            json!({
                "seq": self.file_open_seq,
                "path": resolved,
                "line": line,
                "end_line": end_line,
                "on": effective_on,
            }),
        );
        self.show_files_panel_or_overlay(
            "open_request",
            json!({
                "file": resolved,
                "line": line,
                "end_line": end_line,
                "on": effective_on,
            }),
            window,
            cx,
        );
    }
}

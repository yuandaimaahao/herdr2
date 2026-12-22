use super::*;

impl AppWindow {
    /// Closes any dedicated worktree spaces matching `wt_targets`, trashing unrelated live agents
    /// and returning plain shell PTYs to terminate before core deletes the worktree directories.
    pub(super) fn close_worktree_spaces_for(
        &mut self,
        wt_targets: &[(Option<String>, String)],
        doomed: &[String],
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        if wt_targets.is_empty() {
            return Vec::new();
        }
        let space_ids: Vec<String> = self
            .model
            .spaces
            .iter()
            .filter(|sp| {
                wt_targets.iter().any(|(machine, wt_path)| {
                    self.space_matches_worktree(sp, wt_path, machine.as_deref())
                })
            })
            .map(|sp| sp.id.clone())
            .collect();
        let mut shells_to_kill = Vec::new();
        for sp_id in space_ids {
            let addrs = self.model.remove_space(&sp_id);
            for addr in addrs {
                if doomed.iter().any(|d| d == &addr) {
                    continue;
                }
                if is_acp_addr(&addr) || self.is_agent_pty(&addr) {
                    if let Some(rec) = self
                        .live
                        .get(&addr)
                        .or_else(|| self.ended_acp.get(&addr))
                        .cloned()
                        && !is_trashed_record(&rec)
                    {
                        let snap = self.trash_snapshot(&addr, &rec);
                        self.trash_detached(&addr, snap, cx);
                    }
                } else if self.live.contains_key(&addr) && !shells_to_kill.contains(&addr) {
                    shells_to_kill.push(addr);
                }
            }
        }
        shells_to_kill
    }

    pub(super) fn extract_worktree_info(rec: &Value) -> Option<(String, Option<String>, bool)> {
        let lin = rec.get("lineage")?;
        let wt_path = lin
            .get("worktree_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let wt_branch = lin
            .get("worktree_branch")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let merged = lin
            .get("worktree_merged")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Some((wt_path, wt_branch, merged))
    }

    /// Returns `(worktree_path, worktree_branch, worktree_merged)` if `addr` is a forked agent/terminal
    /// owning an isolated Git worktree (checking live, ended ACP, and recycle-bin records).
    pub(super) fn fork_worktree_info(&self, addr: &str) -> Option<(String, Option<String>, bool)> {
        if let Some(rec) = self.live.get(addr).or_else(|| self.ended_acp.get(addr))
            && let Some(info) = Self::extract_worktree_info(rec)
        {
            return Some(info);
        }
        let trash = mods::shared("agents.trash")?;
        let entry = trash
            .as_array()?
            .iter()
            .find(|v| v.get("address").and_then(Value::as_str) == Some(addr))?;
        Self::extract_worktree_info(entry)
    }

    pub(super) fn parse_worktree_blocked_error(err_text: &str) -> Option<Value> {
        let marker = "WORKTREE_BLOCKED:";
        if let Some(idx) = err_text.find(marker) {
            let rest = &err_text[idx + marker.len()..];
            let mut de = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            if let Some(Ok(v)) = de.next()
                && v.is_object()
            {
                return Some(v);
            }
        }
        let session_owner = err_text.contains("untrusted session workspace provider owner");
        if !session_owner && !err_text.contains("untrusted workspace provider") {
            return None;
        }
        let (owner, config_path) = Self::parse_untrusted_provider_paths(err_text);
        let mut info = json!({
            "code": "untrusted_workspace_provider",
            "session_owner": session_owner,
        });
        if let Some(owner) = owner {
            info["owner"] = json!(owner);
        }
        if let Some(config_path) = config_path {
            info["config_path"] = json!(config_path);
        }
        Some(info)
    }

    fn parse_untrusted_provider_paths(text: &str) -> (Option<String>, Option<String>) {
        let phrase = text
            .find("untrusted session workspace provider owner")
            .or_else(|| text.find("untrusted workspace provider"));
        let Some(phrase) = phrase else { return (None, None) };
        let tail = &text[phrase..];
        let Some(add_idx) = tail.find("add ") else { return (None, None) };
        let after_add = &tail[add_idx + 4..];
        let Some((owner, rest)) = after_add.split_once(" to the JSON array in ") else {
            return (None, None);
        };
        let owner = owner.trim();
        let rest = rest.lines().next().unwrap_or(rest).trim();
        let config = rest.split_once(" (review ").map_or(rest, |(config, _)| config.trim());
        let config = config.trim_end_matches(')').trim();
        (
            (!owner.is_empty()).then(|| owner.to_owned()),
            (!config.is_empty()).then(|| config.to_owned()),
        )
    }

    #[allow(dead_code)]
    pub(super) fn open_worktree_blocked_dialog(
        &mut self,
        source: &str,
        info: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_worktree_blocked_dialog_with_retry(source, info, None, None, window, cx);
    }

    pub(super) fn open_worktree_blocked_dialog_with_retry(
        &mut self,
        source: &str,
        info: &Value,
        machine: Option<&str>,
        retry: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let zh = settings::get().language == settings::Language::ZhCn;
        let code = info
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let cwd = info.get("cwd").and_then(Value::as_str).unwrap_or("").trim();
        let op = info.get("op").and_then(Value::as_str).unwrap_or("git");
        let files: Vec<String> = info
            .get("files")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let total_dirty = info
            .get("total_dirty")
            .and_then(Value::as_u64)
            .unwrap_or(files.len() as u64);
        let source_name = self.worktree_agent_display_name(source, None);
        let target_label = if source_name == source {
            source.to_owned()
        } else {
            format!("{source_name} ({source})")
        };

        let op_zh = match op {
            "merge" => "合并（merge）",
            "rebase" => "变基（rebase）",
            "cherry-pick" => "拣选（cherry-pick）",
            "revert" => "还原（revert）",
            "bisect" => "二分排查（bisect）",
            "conflict" => "冲突合并",
            other => other,
        };

        let untrusted_provider = code == "untrusted_workspace_provider";
        let title = if untrusted_provider {
            if zh {
                "Worktree 被阻止：Workspace Provider 未授权"
            } else {
                "Worktree blocked: workspace provider not authorized"
            }
        } else if zh {
            "无法创建 Worktree 分叉"
        } else {
            "Cannot Create Worktree Fork"
        };

        let (detail, fix_prompt): (String, Option<String>) = match code {
            "not_git_repo" => (
                if zh {
                    format!(
                        "原因：当前工作目录尚未初始化 Git 仓库。\n工作目录：{cwd}\n创建独立 Worktree 分叉前，需要先初始化 Git 仓库并完成至少一次初始提交。你可以点击下方按钮，让当前 Agent（{target_label}）帮你处理。"
                    )
                } else {
                    format!(
                        "Reason: the current working directory is not a Git repository.\nDirectory: {cwd}\nCreating an isolated Worktree fork requires initializing Git and making at least one initial commit. Click below to ask the current agent ({target_label}) to set it up for you."
                    )
                },
                Some(if zh {
                    format!(
                        "我需要基于当前工作目录（{cwd}）创建独立的 Git Worktree 分叉，但当前目录尚未初始化 Git 仓库。请帮我在当前目录执行 git init，按需添加合理的 .gitignore（忽略临时缓存与构建产物），并将现有代码文件做一次初始提交（initial commit），完成后告诉我以便我重新创建 Worktree 分叉。"
                    )
                } else {
                    format!(
                        "I want to create an isolated Git worktree fork from the current directory ({cwd}), but it is not a Git repository yet. Please run `git init`, add a sensible `.gitignore` for build/cache artifacts, and create an initial commit with the existing files. Let me know once it's ready so I can retry creating the Worktree fork."
                    )
                }),
            ),
            "no_commits" => (
                if zh {
                    format!(
                        "原因：当前目录虽然已执行 git init，但还没有任何提交记录（No commits yet）。\n工作目录：{cwd}\nGit Worktree 需要基于至少一个已有提交（HEAD）才能创建独立分支。你可以点击下方按钮，让当前 Agent（{target_label}）帮你完成初始提交。"
                    )
                } else {
                    format!(
                        "Reason: this directory was initialized with `git init`, but has no commits yet.\nDirectory: {cwd}\nGit worktree requires at least one existing commit (HEAD) to branch from. Click below to ask the current agent ({target_label}) to make the initial commit."
                    )
                },
                Some(if zh {
                    format!(
                        "我需要基于当前工作目录（{cwd}）创建独立的 Git Worktree 分叉，但当前 Git 仓库仅初始化了，还没有任何提交记录（No commits yet）。请帮我检查目录中的文件，通过 .gitignore 合理忽略临时缓存文件（如 __pycache__/、node_modules/ 等），然后完成一次初始提交（initial commit），完成后告诉我以便我重新创建 Worktree 分叉。"
                    )
                } else {
                    format!(
                        "I want to create an isolated Git worktree fork from the current directory ({cwd}), but this Git repository has no commits yet. Please review the files, ignore temporary cache artifacts via `.gitignore` (such as `__pycache__/`, `node_modules/`), and make an initial commit. Let me know once it's ready so I can retry creating the Worktree fork."
                    )
                }),
            ),
            "in_progress_op" => (
                if zh {
                    format!(
                        "原因：当前 Git 仓库存在未完成的{op_zh}操作或未解决的合并冲突。\n工作目录：{cwd}\n请先完成或中止当前 Git 操作并保持工作区干净，再创建 Worktree 分叉。你可以点击下方按钮，让当前 Agent（{target_label}）帮你处理。"
                    )
                } else {
                    format!(
                        "Reason: the current Git repository has an unfinished {op} operation or unresolved conflicts.\nDirectory: {cwd}\nPlease finish or abort the in-progress Git operation and leave the working tree clean before creating a Worktree fork. Click below to ask the current agent ({target_label}) to resolve it."
                    )
                },
                Some(if zh {
                    format!(
                        "我需要基于当前工作目录（{cwd}）创建独立的 Git Worktree 分叉，但当前 Git 仓库存在未完成的{op_zh}操作或冲突。请帮我查看 git status，安全地完成或中止该操作并使工作区恢复干净状态，完成后告诉我以便我重新创建 Worktree 分叉。"
                    )
                } else {
                    format!(
                        "I want to create an isolated Git worktree fork from the current directory ({cwd}), but the Git repository has an unfinished {op} operation or unresolved conflicts. Please inspect `git status`, safely finish or abort the operation so the working tree is clean, and let me know once ready."
                    )
                }),
            ),
            "dirty_worktree" => {
                let preview = if files.is_empty() {
                    String::new()
                } else if total_dirty as usize > files.len() {
                    format!("{} ...", files.join(", "))
                } else {
                    files.join(", ")
                };
                (
                    if zh {
                        format!(
                            "原因：当前 Git 仓库存在 {total_dirty} 项未提交的修改或未跟踪文件。\n工作目录：{cwd}\n为避免主干与 Worktree 仓库提交历史不一致，请先提交（或清理/忽略）这些未提交改动后再创建 Worktree 分叉。你可以点击下方按钮，让当前 Agent（{target_label}）帮你整理并提交。"
                        )
                    } else {
                        format!(
                            "Reason: the current Git repository has {total_dirty} uncommitted change(s) or untracked file(s).\nDirectory: {cwd}\nTo keep Git history consistent between main and the forked worktree, please commit (or clean/ignore) these changes first. Click below to ask the current agent ({target_label}) to handle it."
                        )
                    },
                    Some(if zh {
                        format!(
                            "我需要基于当前工作目录（{cwd}）创建独立的 Git Worktree 分叉，但当前 Git 仓库还有未提交的改动（{preview}）。请帮我检查 git status 和 diff，合理配置 .gitignore（忽略临时缓存文件）并将需要保留的改动提交到当前分支，使工作区保持干净后告诉我，以便我重新创建 Worktree 分叉。"
                        )
                    } else {
                        format!(
                            "I want to create an isolated Git worktree fork from the current directory ({cwd}), but the Git repository has uncommitted changes ({preview}). Please inspect `git status` and diff, ignore any temporary cache artifacts via `.gitignore`, and commit the intended changes so the working tree is clean. Let me know once ready."
                        )
                    }),
                )
            }
            "aosp_harness" => {
                let extra = files.first().map(String::as_str).unwrap_or("").trim();
                (
                    if zh {
                        if extra.is_empty() {
                            format!(
                                "原因：当前 AOSP Harness 工作区未通过配对 Worktree 预检。\n工作目录：{cwd}\n请先运行 ./bin/harness check 确认 Git 仓库和 AOSP 分支一致后再重试。"
                            )
                        } else {
                            format!(
                                "原因：当前 AOSP Harness 工作区未通过配对 Worktree 预检。\n工作目录：{cwd}\n详情：{extra}"
                            )
                        }
                    } else if extra.is_empty() {
                        format!(
                            "Reason: the AOSP harness workspace failed paired worktree preflight.\nDirectory: {cwd}\nRun `./bin/harness check` to verify the Git repo and AOSP branches, then retry."
                        )
                    } else {
                        format!(
                            "Reason: the AOSP harness workspace failed paired worktree preflight.\nDirectory: {cwd}\nDetail: {extra}"
                        )
                    },
                    None,
                )
            }
            "untrusted_workspace_provider" => {
                let owner = info.get("owner").and_then(Value::as_str).unwrap_or("").trim();
                let config_path = info.get("config_path").and_then(Value::as_str).unwrap_or("").trim();
                let session_owner = info.get("session_owner").and_then(Value::as_bool).unwrap_or(false);
                let owner_display = if owner.is_empty() { "?" } else { owner };
                let config_display = if config_path.is_empty() { "?" } else { config_path };
                let cwd_display = if cwd.is_empty() { "?" } else { cwd };
                let detail = if zh {
                    format!(
                        "原因：当前工作区（{cwd_display}）的 `.herdr2/workspace-provider` {}宿主尚未加入 `workspace-providers.json` 白名单。\n配置路径：{config_display}\nOwner 路径：{owner_display}\n点击下方按钮可将该 Owner 路径一键加入白名单{}。",
                        if session_owner { "会话工作区" } else { "" },
                        if retry.is_some() { "并重试" } else { "" },
                    )
                } else {
                    format!(
                        "Reason: this workspace ({cwd_display}) has a `.herdr2/workspace-provider` {}owner missing from `workspace-providers.json`.\nConfig path: {config_display}\nOwner path: {owner_display}\nClick below to add this owner path to the allowlist{}.",
                        if session_owner { "session-checkout " } else { "" },
                        if retry.is_some() { " and retry" } else { "" },
                    )
                };
                (detail, None)
            }
            "external_workspace" => (
                if zh {
                    format!(
                        "原因：当前外部工作区尚未授权或未启用配对 Worktree 能力。\n工作目录：{cwd}\n请先确认目录已初始化 Git 仓库、升级至支持 paired.* 的 `.herdr2/workspace-provider`，并将目录物理路径加入 `workspace-providers.json`。"
                    )
                } else {
                    format!(
                        "Reason: this external workspace is not authorized or does not support paired worktrees yet.\nDirectory: {cwd}\nEnsure it is a Git repository with a `paired.*`-capable `.herdr2/workspace-provider` and authorize its canonical path in `workspace-providers.json`."
                    )
                },
                None,
            ),
            _ => (
                if zh {
                    format!("原因：当前工作目录（{cwd}）暂不满足创建 Git Worktree 的条件。")
                } else {
                    format!(
                        "Reason: the current directory ({cwd}) is not ready for creating a Git worktree."
                    )
                },
                None,
            ),
        };

        let items: Vec<Value> = files
            .iter()
            .map(|entry| {
                let trimmed = entry.trim();
                json!({ "name": trimmed })
            })
            .collect();

        let mut props = json!({
            "title": title,
            "detail": detail,
            "items": items,
            "cancelLabel": if zh { "关闭" } else { "Close" },
        });
        let trust_owner = if untrusted_provider {
            info.get("owner").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
        } else {
            None
        };
        if let Some(owner) = trust_owner {
            let machine = machine.map(str::trim).filter(|m| !m.is_empty());
            let args = json!({
                "path": owner,
                "on": machine,
                "retry": retry,
            });
            props["confirmLabel"] = json!(if retry.is_some() {
                if zh { "一键添加配置并重试" } else { "Add to Allowlist & Retry" }
            } else if zh {
                "一键添加配置"
            } else {
                "Add to Allowlist"
            });
            props["command"] = json!({
                "name": "worktree.trust_provider",
                "args": args,
            });
        } else if let Some(prompt_text) = fix_prompt {
            props["confirmLabel"] = json!(if zh {
                format!("发消息让 {source} 处理")
            } else {
                format!("Ask {source} to Fix")
            });
            props["command"] = json!({
                "name": "agent.send",
                "args": {
                    "agent": source,
                    "text": prompt_text,
                    "focus": true,
                }
            });
        } else {
            props["confirmLabel"] = json!(if zh { "知道了" } else { "Got It" });
        }

        self.open_overlay(
            "worktree-blocked".into(),
            json!({
                "mod": "confirm",
                "kind": "dialog",
                "width": 520,
                "props": props,
            }),
            window,
            cx,
        );
    }

    pub(super) fn worktree_agent_display_name(&self, addr: &str, entry: Option<&Value>) -> String {
        let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
        let pick = |v: Option<&Value>, ptr: &str| {
            v.and_then(|x| x.pointer(ptr))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        pick(entry, "/custom_name")
            .or_else(|| pick(rec, "/labels/herdr.name"))
            .or_else(|| pick(entry, "/name"))
            .or_else(|| pick(rec, "/name"))
            .or_else(|| pick(entry, "/tab_name"))
            .or_else(|| pick(entry, "/title"))
            .or_else(|| pick(rec, "/title"))
            .unwrap_or_else(|| addr.to_owned())
    }

    pub(super) fn worktree_confirm_item(
        &self,
        addr: &str,
        entry: Option<&Value>,
        wt_path: &str,
        wt_branch: Option<&str>,
    ) -> Value {
        let label = self.worktree_agent_display_name(addr, entry);
        let space_name = entry
            .and_then(|e| e.get("space_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::path::Path::new(wt_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
        let live = !self.closing_terminals.contains_key(addr)
            && self
                .live
                .get(addr)
                .is_some_and(|r| r.get("state").and_then(Value::as_str) == Some("live"));
        json!({
            "address": addr,
            "name": label,
            "branch": wt_branch.unwrap_or("worktree"),
            "path": wt_path,
            "space_name": space_name,
            "live": live,
        })
    }

    /// Collects all worktree-type forked agents currently in the recycle bin as structured
    /// confirmation items (`address`, `name`, `branch`, `path`, `space_name`, `live`).
    pub(super) fn trashed_fork_worktrees(&self) -> Vec<Value> {
        let list = mods::shared("agents.trash")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for entry in &list {
            let Some(addr) = entry
                .get("address")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            if self.closing_terminals.contains_key(&addr) || !seen.insert(addr.clone()) {
                continue;
            }
            if let Some((wt_path, wt_branch, _)) = self.fork_worktree_info(&addr) {
                out.push(self.worktree_confirm_item(
                    &addr,
                    Some(entry),
                    &wt_path,
                    wt_branch.as_deref(),
                ));
            }
        }
        let mut extra_addrs: Vec<String> = self
            .live
            .iter()
            .filter(|(addr, rec)| {
                !self.closing_terminals.contains_key(*addr)
                    && is_trashed_record(rec)
                    && !seen.contains(*addr)
            })
            .map(|(addr, _)| addr.clone())
            .collect();
        extra_addrs.sort();
        for addr in extra_addrs {
            if let Some((wt_path, wt_branch, _)) = self.fork_worktree_info(&addr) {
                out.push(self.worktree_confirm_item(&addr, None, &wt_path, wt_branch.as_deref()));
            }
        }
        out
    }

    /// Prompts a single confirmation dialog reminding the user that permanently deleting this
    /// worktree-type forked agent from the recycle bin will also remove its entire worktree directory.
    pub(super) fn prompt_purge_fork_worktree(
        &mut self,
        addr: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((wt_path, wt_branch, wt_merged)) = self.fork_worktree_info(addr) else {
            return;
        };
        let entry = mods::shared("agents.trash")
            .and_then(|v| v.as_array().cloned())
            .and_then(|list| {
                list.into_iter()
                    .find(|e| e.get("address").and_then(Value::as_str) == Some(addr))
            });
        let item = self.worktree_confirm_item(addr, entry.as_ref(), &wt_path, wt_branch.as_deref());
        let zh = settings::get().language == settings::Language::ZhCn;
        let title = if zh {
            "删除分叉 Agent 并清理 Worktree？"
        } else {
            "Delete forked agent & clean up Worktree?"
        };
        let detail = if wt_merged {
            if zh {
                "彻底删除该分叉 Agent 后，若 Worktree 目录干净则会移除目录；仅当分支已在 Git 中真正合入目标分支时才会删除分支，未合入提交或未保存改动将被保留："
            } else {
                "Permanently deleting this forked agent removes the Worktree directory only if clean, and deletes its branch only if genuinely Git-merged; unmerged commits and uncommitted edits are preserved:"
            }
        } else if zh {
            "彻底删除该分叉 Agent 后，若 Worktree 目录干净则会移除目录；该分叉分支尚未在 Git 中合入，分支与提交记录将被安全保留："
        } else {
            "Permanently deleting this forked agent removes the Worktree directory only if clean; its Git branch has not been merged yet and will be safely preserved:"
        };
        let spec = json!({
            "mod": "confirm",
            "kind": "dialog",
            "width": 480,
            "props": {
                "title": title,
                "detail": detail,
                "items": [item],
                "confirmLabel": if zh { "确认删除" } else { "Delete & Remove Worktree" },
                "confirmDanger": true,
                "command": {
                    "name": "agent.purge",
                    "args": { "terminal": addr, "confirmed": true }
                }
            }
        });
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// Prompts a single aggregated confirmation dialog when emptying the recycle bin while it
    /// contains one or more worktree-type forked agents.
    pub(super) fn prompt_empty_trash_fork_worktrees(
        &mut self,
        wt_items: &[Value],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if wt_items.is_empty() {
            return;
        }
        let zh = settings::get().language == settings::Language::ZhCn;
        let count = wt_items.len();
        let title = if zh {
            if count == 1 {
                "清空回收站并移除 Worktree？".to_owned()
            } else {
                format!("清空回收站并移除 {count} 个 Worktree？")
            }
        } else if count == 1 {
            "Empty recycle bin & remove Worktree?".to_owned()
        } else {
            format!("Empty recycle bin & remove {count} Worktrees?")
        };
        let detail = if zh {
            format!(
                "回收站中包含 {count} 个 Worktree 类型的分叉 Agent。清空回收站后，仅会移除干净的 Worktree 目录及已在 Git 中真正合入的分支；未合入分支与未保存改动将被安全保留："
            )
        } else {
            format!(
                "The recycle bin contains {count} forked agent(s) with isolated Worktrees. Emptying the recycle bin removes only clean Worktree directories and genuinely Git-merged branches; unmerged branches and dirty files are preserved:"
            )
        };
        let spec = json!({
            "mod": "confirm",
            "kind": "dialog",
            "width": 520,
            "props": {
                "title": title,
                "detail": detail,
                "items": wt_items,
                "confirmLabel": if zh { "确认清空并删除" } else { "Empty & Remove Worktrees" },
                "confirmDanger": true,
                "command": {
                    "name": "agent.empty_trash",
                    "args": { "confirmed": true }
                }
            }
        });
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }
}

/// Parsed `tab.new` session-worktree options (`worktree` mode + optional `worktree_name`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TabWorktree {
    pub mode: Option<String>,
    pub name: Option<String>,
}

/// Parses `tab.new {worktree}`: `auto`, `always`, `off`, or omitted/empty.
pub(super) fn parse_tab_worktree_mode(args: &Value) -> Result<Option<String>, String> {
    match args.get("worktree") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                Ok(None)
            } else if matches!(t, "auto" | "always" | "off") {
                Ok(Some(t.to_owned()))
            } else {
                Err(format!("tab.new worktree must be \"auto\", \"always\" or \"off\", not {t:?}"))
            }
        }
        Some(_) => Err("tab.new worktree must be a string: \"auto\", \"always\" or \"off\"".into()),
    }
}

/// Parses `tab.new {worktree, worktree_name}` (also accepting camelCase `worktreeName`).
pub(super) fn parse_tab_worktree(args: &Value) -> Result<TabWorktree, String> {
    let mode = parse_tab_worktree_mode(args)?;
    let raw_name = args.get("worktree_name").or_else(|| args.get("worktreeName"));
    let name = match raw_name {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        }
        Some(_) => return Err("tab.new worktree_name must be a string".into()),
    };
    Ok(TabWorktree { mode, name })
}

impl AppWindow {
    /// Finds the origin checkout for a live/ended session worktree at `path` (or inside it).
    fn session_worktree_origin_for(&self, path: &str) -> Option<String> {
        let norm = path.trim().replace('\\', "/");
        let norm = norm.trim_end_matches('/');
        if norm.is_empty() {
            return None;
        }
        for rec in self.live.values().chain(self.ended_acp.values()) {
            let Some(wt) = rec
                .pointer("/lineage/worktree_path")
                .and_then(Value::as_str)
                .map(|s| s.trim().replace('\\', "/"))
            else {
                continue;
            };
            let wt = wt.trim_end_matches('/');
            if wt.is_empty() || (norm != wt && !norm.starts_with(&format!("{wt}/"))) {
                continue;
            }
            if let Some(origin) = rec
                .pointer("/lineage/worktree_origin")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(origin.to_owned());
            }
        }
        None
    }

    /// Launch folder for an isolated session-worktree spawn: the space's origin checkout
    /// (or the focused pane's `lineage.worktree_origin`) instead of another session's worktree.
    pub(super) fn worktree_base_folder(&self, space: Option<&str>, on: Option<&str>) -> Option<String> {
        let same_machine = |addr: &str| addr.split_once('/').map(|(m, _)| m) == on;
        let target_space = space.map(str::to_owned).or_else(|| self.model.active_space().map(|p| p.id.clone()));
        if let Some(addr) = self
            .model
            .focused_pane()
            .and_then(|p| {
                let same_space = target_space.as_deref().is_none_or(|sp| self.model.space_of(&p).is_some_and(|s| s.id == sp));
                same_space.then(|| self.model.address_of(&p)).flatten()
            })
            .filter(|a| same_machine(a))
            && let Some(origin) = self
                .live
                .get(&addr)
                .or_else(|| self.ended_acp.get(&addr))
                .and_then(|r| r.pointer("/lineage/worktree_origin"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(origin.to_owned());
        }
        let folder = target_space
            .and_then(|id| self.model.space(&id))
            .map(|p| p.folder.clone())
            .filter(|f| !f.is_empty() && !space_routing::is_managed_worker_worktree_path(f))?;
        Some(self.session_worktree_origin_for(&folder).unwrap_or(folder))
    }

    /// Only honour `worktree_base_folder` when this launch actually asks for isolation.
    pub(super) fn worktree_base_for(&self, worktree: &worktrees::TabWorktree, space: Option<&str>, on: Option<&str>) -> Option<String> {
        if !matches!(worktree.mode.as_deref(), Some("always" | "auto")) {
            return None;
        }
        self.worktree_base_folder(space, on)
    }

    /// Follows the active pane's live folder for unnamed, unlocked, agent-free spaces
    /// once every pane has moved away from the inherited `sp.folder`.
    pub(super) fn sync_unlocked_space_folders(&mut self) -> bool {
        let local_home = mods::home().to_string_lossy().into_owned();
        let mut updates: Vec<(String, String)> = Vec::new();
        for sp in &self.model.spaces {
            if !sp.name.is_empty() || self.model.locked_space_folders.contains_key(&sp.id) {
                continue;
            }
            let has_agent = sp.tabs.iter().flat_map(|c| c.root.panes()).any(|n| {
                if n.acp_terminal().is_some() {
                    return true;
                }
                let Some(addr) = n.any_terminal() else { return false };
                self.model.status(addr).is_some()
                    || self.is_agent_pty(addr)
                    || self.live.get(addr).is_some_and(|rec| self.is_live_active_agent(addr, rec))
            });
            if has_agent {
                continue;
            }
            let Some(pane) = sp
                .active_tab()
                .and_then(|c| {
                    c.focused_pane()
                        .and_then(|id| c.root.find(&id))
                        .filter(|n| n.any_terminal().is_some())
                        .or_else(|| c.root.panes().into_iter().find(|n| n.any_terminal().is_some()))
                })
                .or_else(|| sp.tabs.iter().flat_map(|c| c.root.panes()).find(|n| n.any_terminal().is_some()))
            else {
                continue;
            };
            let pane_folder = |n: &Node| -> Option<String> {
                let addr = n.any_terminal()?;
                self.model
                    .folder_info
                    .get(addr)
                    .map(|f| f.top.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| self.model.pane_folders.get(&n.id).map(|s| s.trim()).filter(|s| !s.is_empty()).map(str::to_owned))
                    .or_else(|| self.cwds.get(addr).map(|s| s.trim()).filter(|s| !s.is_empty()).map(str::to_owned))
            };
            let Some(target) = pane_folder(pane) else { continue };
            if space_routing::is_managed_worker_worktree_path(&target) || same_path(&sp.folder, &target) {
                continue;
            }
            let is_remote = sp.machine.is_some();
            if !sp.folder.is_empty() && !model::is_home_like_folder(&sp.folder, &local_home, is_remote) {
                let still_in_old = sp.tabs.iter().flat_map(|c| c.root.panes()).any(|n| {
                    n.id != pane.id && pane_folder(n).is_some_and(|f| path_within_or_eq(&f, &sp.folder))
                });
                if still_in_old {
                    continue;
                }
            }
            updates.push((sp.id.clone(), target));
        }
        let mut changed = false;
        for (sid, target) in updates {
            if let Some(sp) = self.model.space_mut(&sid)
                && sp.folder != target
            {
                sp.folder = target;
                changed = true;
            }
        }
        changed
    }
}


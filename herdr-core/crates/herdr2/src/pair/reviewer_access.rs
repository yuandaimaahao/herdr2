//! Restricted reviewers require both a permission gate and enforced local checkout mounts.
//! Remote services must still grant read-only credentials independently.
use super::types::*;
use crate::{
    drove::{sandbox, types::RoleAccessMode},
    rpc::RpcError,
    runtime::Core,
    worktree,
};
use std::path::Path;

pub(super) fn validate(spec: &PairSubSpec) -> Result<(), RpcError> {
    if spec.active_reviewer().is_some_and(|r| r.access == PairReviewerAccess::Restricted)
        && (!spec.sandbox
            || spec.active_reviewer().is_some_and(|r| r.kind != PairSubKind::Acp)
            || sandbox::sandbox_backend() != "bwrap")
    {
        return Err(RpcError::invalid_params(
            "restricted review requires an ACP reviewer, --sandbox true and working Linux bwrap on the target host",
        ));
    }
    Ok(())
}

pub(crate) fn wrap(
    core: &Core,
    argv: &[String],
    cwd: &str,
    enabled: bool,
    owner: Option<&str>,
    explorer: bool,
) -> Result<Vec<String>, RpcError> {
    let paths = &core.drove.paths;
    let Some(owner) = owner else {
        return Ok(if enabled {
            sandbox::wrap_worker_argv(argv, paths, cwd, RoleAccessMode::Writable, true).0
        } else {
            argv.to_vec()
        });
    };
    let fail = || RpcError::invalid_params("cannot enforce restricted reviewer mounts");
    if !enabled {
        return Err(fail());
    }
    let checkout = worktree::normalize_owner(Path::new(cwd)).map_err(RpcError::internal)?.repo_root;
    let root = worktree::normalize_owner(Path::new(owner)).map_err(RpcError::internal)?.repo_root;
    worktree::validate_owned_worktree(&root, &checkout).map_err(RpcError::internal)?;
    let checkout = checkout.to_str().ok_or_else(fail)?;
    let root = root.to_str().ok_or_else(fail)?;
    let (mut wrapped, backend) = sandbox::wrap_worker_argv(argv, paths, checkout, RoleAccessMode::Readonly, true);
    if backend != "bwrap" || root == "/" || checkout == "/" {
        return Err(fail());
    }
    // Mount the owner before the checkout so a subdirectory bind protects both full trees.
    let mount = wrapped.windows(3).position(|args| args == ["--ro-bind", checkout, checkout]).ok_or_else(fail)?;
    wrapped.splice(mount..mount, ["--ro-bind".into(), root.into(), root.into()]);
    if explorer {
        // A fresh investigator has no mutable cache or ambient local RPC access.
        let root_mount = wrapped.windows(3).position(|a| a == ["--dev-bind", "/", "/"]).ok_or_else(fail)?;
        wrapped[root_mount] = "--ro-bind".into();
        let mut extras = vec!["--dev".to_owned(), "/dev".to_owned()];
        for socket in [&core.paths.socket, &core.paths.holder_socket] {
            if socket.exists() {
                extras.extend(["--ro-bind".into(), "/dev/null".into(), socket.to_str().ok_or_else(fail)?.into()]);
            }
        }
        let end = wrapped.iter().position(|a| a == "--").ok_or_else(fail)?;
        wrapped.splice(end..end, extras);
    }
    Ok(wrapped)
}

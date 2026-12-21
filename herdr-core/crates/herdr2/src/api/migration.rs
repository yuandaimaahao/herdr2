use super::*;

pub(super) async fn migration_status(
    core: Ctx<'_>,
    _p: Empty,
) -> Result<crate::migration::MigrationStatusResult, RpcError> {
    crate::migration::status(&core.paths)
}

pub(super) async fn migration_export(
    core: Ctx<'_>,
    p: crate::migration::MigrationExportParams,
) -> Result<crate::migration::MigrationExportResult, RpcError> {
    crate::migration::export(&core.paths, p)
}

pub(super) async fn migration_clean_mcp(
    core: Ctx<'_>,
    p: crate::migration::MigrationCleanMcpParams,
) -> Result<crate::migration::MigrationCleanMcpResult, RpcError> {
    crate::migration::clean_mcp(&core.paths, p)
}

pub(super) async fn migration_dismiss(
    core: Ctx<'_>,
    _p: Empty,
) -> Result<crate::migration::MigrationDismissResult, RpcError> {
    crate::migration::dismiss(&core.paths)
}

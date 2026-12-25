//! `cli` 的 cookies 命令组（0.7.0 拆分）。

use super::*;

pub(crate) async fn cookies_cmd(ctx: &Ctx, action: CookiesAction) -> Result<u8> {
    match action {
        CookiesAction::Probe { from, profile } => {
            cookies_probe(ctx, from.as_deref(), profile.as_deref()).await
        }
        CookiesAction::Import {
            from,
            profile,
            domain,
            limit,
            dry_run,
            verbose,
        } => {
            cookies_import(
                ctx,
                &from,
                profile.as_deref(),
                &domain,
                limit,
                dry_run,
                verbose,
            )
            .await
        }
        CookiesAction::Export { out, domain } => cookies_export(ctx, &out, &domain).await,
        CookiesAction::List {
            domain,
            show_values,
        } => cookies_list(ctx, &domain, show_values).await,
    }
}

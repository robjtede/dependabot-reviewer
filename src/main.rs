mod app;
mod cli;
mod error;
mod github;

use clap::Parser as _;
use error_stack::Report;

use crate::{
    app::App,
    cli::{Cli, GhAuthMode},
    error::AppError,
};

#[tokio::main]
async fn main() -> Result<(), Report<AppError>> {
    let cli = Cli::parse();

    if cli.edit_config {
        return App::edit_config();
    }

    let gh_preference = match cli.use_gh_auth_token {
        Some(GhAuthMode::Always) => Some(true),
        Some(GhAuthMode::Never) => Some(false),
        Some(GhAuthMode::Once) | None => None,
    };

    if cli.save_default_orgs && cli.org.is_empty() {
        return Err(Report::new(AppError::InvalidInput)
            .attach("--save-default-orgs requires at least one --org value to persist."));
    }

    if cli.save_default_orgs || gh_preference.is_some() {
        let orgs = cli.save_default_orgs.then_some(cli.org);
        return App::update_settings(orgs, gh_preference);
    }

    if let Some(app) = App::new(cli).await? {
        app.run().await?;
    }

    Ok(())
}

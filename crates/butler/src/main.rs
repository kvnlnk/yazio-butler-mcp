//! Single-account stdio server. No HTTP listener or background daemon.
mod journal;
mod mcp;

use butler_core::{
    Diary, Meal, Unit,
    demo::Demo,
    preview::{self, Portion},
};
use butler_yazio::Yazio;
use clap::{Parser, Subcommand};
use jiff::{Timestamp, tz::TimeZone};
use journal::Journal;
use rmcp::{ServiceExt, transport::stdio};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf, sync::Arc};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(version, about = "An unofficial, local YAZIO MCP server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Print a sample day and meal preview without credentials or network access.
    Demo,
    /// Serve MCP over standard input and output.
    Serve {
        /// Use a fresh, in-memory diary.
        #[arg(long)]
        demo: bool,
        /// Only expose day, period, find_food and recent_foods.
        #[arg(long, conflicts_with = "allow_writes")]
        read_only: bool,
        /// Enable live writes with a client confirmation for each change.
        #[arg(long, conflicts_with = "demo")]
        allow_writes: bool,
    },
}

fn setting(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_owned())
}
fn required(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("Set {name} or start with --demo").into())
}

/// Public OAuth client embedded by scripts/build-live.py. Plain builds have none.
const BUNDLED_CLIENT: Option<(&str, &str)> = match (
    option_env!("BUTLER_DEFAULT_CLIENT_ID"),
    option_env!("BUTLER_DEFAULT_CLIENT_SECRET"),
) {
    (None, None) => None,
    (Some(id), Some(secret)) if !id.trim_ascii().is_empty() && !secret.trim_ascii().is_empty() => {
        Some((id, secret))
    }
    _ => panic!("Set both BUTLER_DEFAULT_CLIENT_ID and BUTLER_DEFAULT_CLIENT_SECRET or neither"),
};

type Setting = std::result::Result<String, env::VarError>;

/// Pick a complete override or the bundled pair. Never mix the two.
fn oauth_client(
    id: Setting,
    secret: Setting,
    bundled: Option<(&str, &str)>,
) -> Result<(String, String)> {
    use env::VarError::NotPresent;
    match (id, secret) {
        (Ok(id), Ok(secret)) if !id.trim().is_empty() && !secret.trim().is_empty() => {
            Ok((id, secret))
        }
        (Err(NotPresent), Err(NotPresent)) => bundled
            .map(|(id, secret)| (id.to_owned(), secret.to_owned()))
            .ok_or_else(|| {
                "No bundled OAuth client. Build with python3 scripts/build-live.py \
                 or set YAZIO_CLIENT_ID and YAZIO_CLIENT_SECRET"
                    .into()
            }),
        _ => Err(
            "Set both YAZIO_CLIENT_ID and YAZIO_CLIENT_SECRET to nonempty values or unset both"
                .into(),
        ),
    }
}

fn state(username: &str) -> Result<Journal> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .filter(|p| p.is_absolute())
        .ok_or("Set XDG_STATE_HOME to an absolute path")?;
    let dir = base.join("yazio-butler");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(&dir)?;
    let hash = Sha256::digest(username.trim().to_lowercase());
    Ok(Journal::open(&dir.join(format!("{hash:x}.sqlite3")))?)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let zone = TimeZone::get(&setting("BUTLER_TIMEZONE", "Europe/Berlin"))
        .map_err(|_| "Invalid BUTLER_TIMEZONE")?;
    let today = Timestamp::now().to_zoned_datetime(zone.clone()).date();
    let Command::Serve {
        demo,
        read_only,
        allow_writes,
    } = cli.command
    else {
        let diary = Demo::new(today);
        let day = diary.day(today).await?;
        let skyr = diary
            .search("skyr")
            .await?
            .into_iter()
            .next()
            .ok_or("Missing demo product")?;
        let item = Portion {
            product_id: skyr.id,
            amount: 150.,
            unit: Unit::G,
        };
        let items = preview::prepare(&diary, today, Meal::Snack, &[item]).await?;
        println!(
            "YAZIO Butler · Offline demo\n\nBreakfast: {:.0} kcal · {:.1} g protein\n\nAdd these items?\n{}\n\nPreview only. Try 'yazio-butler serve --demo' in your MCP client to confirm or undo.",
            day.consumed.kcal,
            day.consumed.protein_g,
            preview::describe(&items)?
        );
        return Ok(());
    };

    let (diary, journal): (Arc<dyn Diary>, _) = if demo {
        (
            Arc::new(Demo::new(today)),
            (!read_only).then(Journal::memory).transpose()?,
        )
    } else {
        let name = required("YAZIO_USERNAME")?;
        let password = required("YAZIO_PASSWORD")?;
        let (client_id, client_secret) = oauth_client(
            env::var("YAZIO_CLIENT_ID"),
            env::var("YAZIO_CLIENT_SECRET"),
            BUNDLED_CLIENT,
        )?;
        let client = Yazio::new(
            name.clone(),
            password,
            client_id,
            client_secret,
            setting("BUTLER_COUNTRY", "DE"),
            setting("BUTLER_LOCALE", "de_DE"),
        )
        .map_err(|_| "Check YAZIO credentials, BUTLER_COUNTRY (DE) and BUTLER_LOCALE (de_DE)")?;
        (
            Arc::new(client),
            allow_writes.then(|| state(&name)).transpose()?,
        )
    };
    mcp::Butler::new(diary, journal, zone, demo)
        .serve(stdio())
        .await
        .map_err(|_| "MCP initialization failed")?
        .waiting()
        .await
        .map_err(|_| "MCP session failed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUNDLED: Option<(&str, &str)> = Some(("bundled-id", "bundled-secret"));

    fn pair(id: &str, secret: &str) -> (String, String) {
        (id.to_owned(), secret.to_owned())
    }

    #[test]
    fn complete_override_replaces_the_bundled_client() {
        for bundled in [BUNDLED, None] {
            let client = oauth_client(Ok("own-id".into()), Ok("own-secret".into()), bundled);
            assert_eq!(client.unwrap(), pair("own-id", "own-secret"));
        }
    }

    #[test]
    fn bundled_client_is_used_only_without_overrides() {
        let unset = || Err(env::VarError::NotPresent);
        let client = oauth_client(unset(), unset(), BUNDLED);
        assert_eq!(client.unwrap(), pair("bundled-id", "bundled-secret"));
        assert!(oauth_client(unset(), unset(), None).is_err());
        assert!(oauth_client(Ok("own-id".into()), unset(), BUNDLED).is_err());
        assert!(oauth_client(unset(), Ok("own-secret".into()), BUNDLED).is_err());
    }
}

mod client;
mod decision;
mod sixel;
mod tui;

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Load an existing Ed25519 private key in PKCS#8 DER format.
    #[arg(
        long,
        global = true,
        env = "GALLEAN_AGENT_KEY_FILE",
        value_name = "PATH"
    )]
    key_file: Option<PathBuf>,

    /// Use a 32-byte Ed25519 seed encoded as 64 hex characters.
    #[arg(
        long,
        global = true,
        env = "GALLEAN_AGENT_KEY",
        hide_env_values = true,
        value_name = "HEX",
        conflicts_with = "key_file"
    )]
    key: Option<String>,

    /// Request exclusive control after pairing.
    #[arg(long, global = true)]
    autoplay: bool,

    /// Show a schematic sixel map in the TUI (toggle with 'm').
    #[arg(long, global = true)]
    map: bool,

    /// Loopback address of the game server.
    #[arg(value_name = "IP:PORT")]
    address: Option<SocketAddr>,

    #[command(subcommand)]
    mode: Option<Mode>,
}

#[derive(Debug, Subcommand)]
enum Mode {
    /// Select and send individual game commands in a terminal UI.
    Tui {
        /// Loopback address of the game server.
        #[arg(value_name = "IP:PORT")]
        address: Option<SocketAddr>,
    },
    /// Ask a local decision model for the next command after the prompt is approved in Gallean.
    Decision {
        /// Loopback address of the game server.
        #[arg(value_name = "IP:PORT")]
        address: Option<SocketAddr>,
        /// Decision API model id. `jaredpalmer/kev-9b` is sent as `kev-9b`.
        #[arg(long, default_value = "jaredpalmer/kev-9b")]
        model: String,
    },
}

impl Cli {
    fn address(&self) -> SocketAddr {
        let mode_address = match &self.mode {
            Some(Mode::Tui { address } | Mode::Decision { address, .. }) => *address,
            None => None,
        };
        mode_address
            .or(self.address)
            .unwrap_or(client::DEFAULT_ADDRESS)
    }
}

fn main() {
    if let Err(error) = run(Cli::parse()) {
        eprintln!("gallean-agent: {error}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let address = cli.address();
    let autoplay = cli.autoplay;
    let identity =
        client::AgentIdentity::load(address, cli.key_file.as_deref(), cli.key.as_deref())?;

    if let Some(Mode::Decision { model, .. }) = &cli.mode {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .init();
        tracing::info!(%address, %model, "connecting to the game");
        return decision::run(identity, model, show_pairing_notice);
    }

    if matches!(cli.mode, Some(Mode::Tui { .. })) {
        tui::run(identity, autoplay, cli.map)
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .init();

        tracing::info!(%address, autoplay, "connecting to the game");
        if autoplay {
            client::play(
                identity,
                |request| {
                    let index = gallean_agent::policy::choose(&request).ok()?;
                    tracing::info!(index, action = %request.commands[usize::from(index)], "chosen");
                    Some(index)
                },
                || false,
                show_pairing_notice,
            )
        } else {
            client::watch(
                identity,
                |snapshot| {
                    if let Some(request) = snapshot {
                        if let Ok(index) = gallean_agent::policy::choose(&request) {
                            tracing::info!(turn = request.turn, action = %request.commands[usize::from(index)], "suggestion");
                        }
                    }
                },
                || false,
                show_pairing_notice,
            )
        }
    }
}

fn show_pairing_notice(notice: &str) {
    if !notice.is_empty() {
        eprintln!("{notice}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_same_key_option_for_both_modes() {
        for args in [
            vec!["agent", "--key-file", "known.pkcs8", "127.0.0.1:8000"],
            vec![
                "agent",
                "tui",
                "--key-file",
                "known.pkcs8",
                "127.0.0.1:8000",
            ],
            vec![
                "agent",
                "decision",
                "--model",
                "jaredpalmer/kev-9b",
                "--key-file",
                "known.pkcs8",
                "127.0.0.1:8000",
            ],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(
                cli.key_file.as_deref(),
                Some(std::path::Path::new("known.pkcs8"))
            );
            assert_eq!(cli.address().port(), 8000);
        }
    }
}

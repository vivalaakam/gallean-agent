mod app;
mod client;
mod decision;
mod gui;

use clap::Parser;
use std::net::SocketAddr;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Use a 32-byte Ed25519 seed encoded as 64 hex characters.
    #[arg(
        long,
        env = "GALLEAN_AGENT_KEY",
        hide_env_values = true,
        value_name = "HEX"
    )]
    key: Option<String>,
    /// Request exclusive control after pairing.
    #[arg(long)]
    autoplay: bool,
    /// Decision API model id.
    #[arg(long, default_value = "jaredpalmer/kev-9b")]
    model: String,
    /// Loopback address of the game server.
    #[arg(value_name = "IP:PORT", default_value_t = client::DEFAULT_ADDRESS)]
    address: SocketAddr,
}

fn main() {
    if let Err(error) = run(Cli::parse()) {
        eprintln!("gallean-agent: {error}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let identity = client::AgentIdentity::load(cli.address, cli.key.as_deref())?;
    gui::run(identity, cli.autoplay, &cli.model)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gui_options_and_rejects_terminal_modes() {
        let cli = Cli::try_parse_from(["agent", "--key", "aabb", "127.0.0.1:8000"]).unwrap();
        assert_eq!(cli.key.as_deref(), Some("aabb"));
        assert_eq!(cli.address.port(), 8000);
        assert!(Cli::try_parse_from(["agent", "tui"]).is_err());
        assert!(Cli::try_parse_from(["agent", "watch"]).is_err());
    }
}

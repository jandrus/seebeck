// `say!` prints without a panic when the reader has gone away.
#![warn(clippy::print_stdout)]

mod alerts;
mod auth;
mod cli;
mod client;
mod commands;
mod config;
mod core;
mod delivery;
mod email;
mod fleet;
mod http;
mod limits;
mod mcp;
mod net;
mod notify;
mod openapi;
mod poller;
mod privilege;
mod rules;
mod serve;
mod setup;
mod storage;
mod telegram;
mod wording;

use clap::Parser;
use seebeck_protocol::CliEnvelope;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "seebeck=info".into()),
        )
        .init();

    let cli = cli::Cli::parse();
    let json = cli.json;
    let code = cli::run(cli).await.unwrap_or_else(|e| {
        if json {
            cli::print_json(&CliEnvelope::<()>::err(e.code, e.message, None));
        } else {
            eprintln!("error: {}", e.message);
        }
        e.exit
    });
    std::process::exit(code);
}

#[cfg(test)]
mod tests;

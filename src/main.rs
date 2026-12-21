mod catalog;
mod client;
mod connector_login;
mod official;
mod server;
mod transport;

use tracing_subscriber::{
    filter::{LevelFilter, Targets},
    prelude::*,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Dependency diagnostics can include peer-supplied values, even at warn level.
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(Targets::new().with_target(env!("CARGO_CRATE_NAME"), LevelFilter::WARN))
        .try_init()?;
    transport::run().await
}

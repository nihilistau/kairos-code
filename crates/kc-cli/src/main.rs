use clap::Parser;

/// Kairos Code: a local-first coding and agent harness.
#[derive(Parser)]
#[command(name = "kc", version)]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
    println!("kc {}", env!("CARGO_PKG_VERSION"));
}

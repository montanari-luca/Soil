//! Soil gives an AI agent the real screen, mouse and keyboard of this computer, as an MCP server on stdio.

mod ask;
mod cli;
mod desktop;
mod doctor;
mod frame;
mod geometry;
mod keys;
mod pipeline;
mod policy;
mod server;
mod takeover;
mod tools;

use std::sync::Arc;

use clap::Parser;
use rmcp::ServiceExt;
use tokio_util::sync::CancellationToken;

use crate::cli::{Cli, Command, Options};
use crate::desktop::Desktop;
use crate::desktop::real::{self, NativeDialog};

fn main() {
    let cli = Cli::parse();
    #[cfg(target_os = "macos")]
    if let Some(Command::Picture { display }) = cli.command {
        std::process::exit(real::send_picture(display));
    }
    let code = real::run(move |desktop| match cli.command {
        Some(Command::Doctor { json }) => {
            let report = doctor::examine(&*desktop);
            println!("{}", if json { report.json } else { report.text });
            i32::from(!report.ok)
        }
        #[cfg(target_os = "macos")]
        Some(Command::Picture { .. }) => unreachable!("handled above"),
        None => match serve(desktop, &cli.options) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("soil: {e}");
                1
            }
        },
    });
    // Not a return: a thread still waiting for stdin would keep the process alive.
    std::process::exit(code);
}

/// Serve MCP on stdin and stdout until the host closes them or the process is told to end.
fn serve(desktop: Arc<dyn Desktop>, options: &Options) -> Result<(), String> {
    let shutdown = CancellationToken::new();
    let soil = pipeline::Soil::new(desktop, options.settings(), shutdown.clone());
    let server = server::Server::new(soil.clone(), options.ask, Arc::new(NativeDialog));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("can't start: {e}"))?;
    let result = runtime.block_on(async {
        tokio::select! {
            result = async {
                let running = server
                    .serve((tokio::io::stdin(), tokio::io::stdout()))
                    .await
                    .map_err(|e| format!("the host didn't start an MCP session: {e}"))?;
                running.waiting().await.map(drop).map_err(|e| e.to_string())
            } => result,
            _ = told_to_end() => Ok(()),
        }
    });
    // Before anything else: no key or button may stay down.
    soil.close();
    runtime.shutdown_background();
    result
}

#[cfg(unix)]
async fn told_to_end() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut hup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = hup.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(windows)]
async fn told_to_end() {
    let _ = tokio::signal::ctrl_c().await;
}

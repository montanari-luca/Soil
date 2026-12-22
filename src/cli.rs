//! The command line. Every setting is a flag, because some hosts remove environment variables; `SOIL_*` works too.

use std::time::Duration;

use clap::{Args, Parser, Subcommand};

use crate::ask::AskWay;
use crate::frame::ImageFormat;
use crate::pipeline;
use crate::policy::Mode;

/// Gives an AI agent this computer's real screen, mouse and keyboard, as an MCP server on stdio.
///
/// Without a command, it serves MCP: an app starts it and talks to it over stdin and stdout.
#[derive(Debug, Parser)]
#[command(name = "soil", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
    #[command(flatten)]
    pub options: Options,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check whether Soil can see and control this computer.
    Doctor {
        /// Print JSON, for host apps.
        #[arg(long)]
        json: bool,
    },
    /// Soil starts itself with this for every picture on macOS.
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    Picture { display: u32 },
}

#[derive(Debug, Clone, Args)]
pub struct Options {
    /// When to ask the user: before every action, before actions that look dangerous, or never.
    #[arg(long, value_enum, default_value = "auto", env = "SOIL_MODE")]
    pub mode: Mode,
    /// How to ask: through the host app when it can, else in a dialog; or only one of them.
    #[arg(long, value_enum, default_value = "auto", env = "SOIL_ASK")]
    pub ask: AskWay,
    /// Seconds to wait for an answer. No answer is a no.
    #[arg(long, default_value_t = 45, value_parser = clap::value_parser!(u64).range(5..=50), env = "SOIL_ASK_TIMEOUT")]
    pub ask_timeout: u64,
    /// Longest edge of the images sent to the agent, in pixels.
    #[arg(long, default_value_t = 1568, value_parser = clap::value_parser!(u32).range(400..=8000), env = "SOIL_MAX_EDGE")]
    pub max_edge: u32,
    /// Format of the images sent to the agent.
    #[arg(long, value_enum, default_value = "jpeg", env = "SOIL_IMAGE_FORMAT")]
    pub image_format: ImageFormat,
}

impl Options {
    pub fn settings(&self) -> pipeline::Settings {
        pipeline::Settings {
            mode: self.mode,
            ask_timeout: Duration::from_secs(self.ask_timeout),
            max_edge: self.max_edge,
            format: self.image_format,
            budget: pipeline::BUDGET,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let cli = Cli::parse_from(["soil"]);
        assert!(cli.command.is_none());
        assert_eq!(cli.options.mode, Mode::Auto);
        assert_eq!(cli.options.ask, AskWay::Auto);
        assert_eq!(cli.options.ask_timeout, 45);
        assert_eq!(cli.options.max_edge, 1568);
        assert_eq!(cli.options.image_format, ImageFormat::Jpeg);
    }

    #[test]
    fn refuses_unknown_modes() {
        assert!(Cli::try_parse_from(["soil", "--mode", "yolo"]).is_err());
        assert!(Cli::try_parse_from(["soil", "--ask-timeout", "0"]).is_err());
    }
}

//! The smallest useful host: it starts Soil, looks at the screen, does one action and answers Soil's question.
//!
//! ```sh
//! cargo build && cargo run --example host
//! ```
//!
//! A real host gives the tools and the images to a model and runs the calls the model asks for.

use std::io::Write;

use base64::Engine;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, ElicitationCapability, Implementation,
};
use rmcp::service::{RequestContext, RoleClient};
use rmcp::transport::TokioChildProcess;
use rmcp::{ErrorData, ServiceExt};
use serde_json::json;

struct Host;

impl ClientHandler for Host {
    /// Saying "elicitation" here is what makes Soil ask through this app instead of in its own dialog.
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        capabilities.elicitation = Some(ElicitationCapability::new());
        ClientConfig::new(capabilities, Implementation::new("example-host", "1.0.0"))
    }

    /// Soil asks the user something. Show the message as it is; accepting is the yes.
    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        let ElicitRequestParams::FormElicitationParams { message, .. } = request else {
            return Ok(ElicitResult::new(ElicitationAction::Decline));
        };
        let yes = tokio::task::spawn_blocking(move || {
            print!("\n{message}\n\nAllow? [y/N] ");
            let _ = std::io::stdout().flush();
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer).is_ok()
                && answer.trim().eq_ignore_ascii_case("y")
        })
        .await
        .unwrap_or(false);
        Ok(ElicitResult::new(if yes {
            ElicitationAction::Accept
        } else {
            ElicitationAction::Decline
        }))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // An installed Soil is just "soil". This takes the one built next to the example.
    let soil = std::env::current_exe()?
        .parent()
        .and_then(|examples| examples.parent())
        .map(|folder| folder.join(format!("soil{}", std::env::consts::EXE_SUFFIX)))
        .filter(|path| path.exists())
        .unwrap_or_else(|| "soil".into());
    let mut command = tokio::process::Command::new(soil);
    command.args(["--mode", "manual"]);
    let client = Host.serve(TokioChildProcess::new(command)?).await?;

    for tool in client.list_all_tools().await? {
        println!("{}", tool.name);
    }

    let shot = client
        .call_tool(CallToolRequestParams::new("screenshot"))
        .await?;
    println!("\n{}", text(&shot));
    if let Some(image) = shot.content.iter().find_map(|c| c.as_image()) {
        let data = base64::engine::general_purpose::STANDARD.decode(&image.data)?;
        let file = std::env::temp_dir().join("soil-screenshot.jpg");
        std::fs::write(&file, data)?;
        println!("Saved as {}", file.display());
    }

    // Positions are pixels of the image above.
    let arguments =
        json!({"x": 200, "y": 200, "intent": "Show how an action works", "risky": false});
    let action =
        CallToolRequestParams::new("move").with_arguments(arguments.as_object().unwrap().clone());
    println!("\n{}", text(&client.call_tool(action).await?));

    client.cancel().await?;
    Ok(())
}

fn text(result: &CallToolResult) -> String {
    let parts = result.content.iter().filter_map(|c| c.as_text());
    parts.map(|t| t.text.as_str()).collect()
}

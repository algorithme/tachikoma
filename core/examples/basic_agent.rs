use std::{error::Error, fs, io, path::Path, process::ExitCode, sync::Arc};

use tracing_subscriber::prelude::*;

use tachikoma_core::{
    AnthropicConfig, OpenAIAuthMode, OpenAIConfig, RetryConfig, SecretString,
    agent::{
        AgentConfig, AgentOutcome, ConfigurableAgent, PromptSource,
        service::{OutputValidatorRegistry, PromptRegistry},
    },
    clients::llm::{anthropic_client::AnthropicChat, openai_client::OpenAIChat},
    llm::{ContentPart, ImageInput, LLMChat, LLMMessage, ModelCapabilities, UserContent},
};

const USAGE: &str = "Usage: cargo run -p tachikoma-core --example basic_agent -- [--debug] \
[--connection openai_subscription|openai_api_key|anthropic_api_key] [--image PATH]... MODEL [\"TASK\"]";

const HELP: &str = "
--debug       Print prompts, tool definitions, model text and tool-call arguments to stderr.
              Images are logged as count, media type and size only.
--connection  openai_subscription (default, saved ChatGPT authorization),
              openai_api_key (reads OPENAI_API_KEY) or anthropic_api_key (reads ANTHROPIC_API_KEY).
--image PATH  Attach a PNG, JPEG, GIF or WebP file (repeatable). Images are sent before the task.
              Without --image, TASK defaults to \"What is 2 + 2?\"; with images it may be omitted.";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn usage_error() -> Box<dyn Error> {
    io::Error::new(io::ErrorKind::InvalidInput, USAGE).into()
}

async fn run() -> Result<(), Box<dyn Error>> {
    let mut debug = false;
    let mut connection = "openai_subscription".to_owned();
    let mut image_paths = Vec::new();
    let mut positional = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}\n{HELP}");
                return Ok(());
            }
            "--debug" => debug = true,
            "--connection" => connection = args.next().ok_or_else(usage_error)?,
            "--image" => image_paths.push(args.next().ok_or_else(usage_error)?),
            _ => positional.push(argument),
        }
    }
    let (model, task) = match positional.as_slice() {
        [model] if image_paths.is_empty() => (model.clone(), "What is 2 + 2?".to_owned()),
        [model] => (model.clone(), String::new()),
        [model, task] => (model.clone(), task.clone()),
        _ => return Err(usage_error()),
    };
    if model.trim().is_empty() {
        return Err(usage_error());
    }

    let level = if debug {
        tracing::Level::DEBUG
    } else {
        tracing::Level::INFO
    };
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::filter::Targets::new()
                .with_target("tachikoma_core", level)
                .with_target("basic_agent", level),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_target(false)
                .with_ansi(false),
        )
        .init();

    let mut parts = image_paths
        .iter()
        .map(|path| read_image(Path::new(path)).map(ContentPart::Image))
        .collect::<Result<Vec<_>, _>>()?;
    if !task.trim().is_empty() {
        parts.push(ContentPart::Text(task));
    }
    let content = UserContent::from(parts);

    tracing::info!("Loading agent profile, prompt, output schema and model capabilities");
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
    let config = AgentConfig::from_profile_file(resources.join("agents/default.json"))?;
    let prompts = PromptRegistry::from_directory(
        resources.join("templates"),
        PromptSource::Reference("configurable_agent_prefix".into()),
    )?;
    let validators = OutputValidatorRegistry::from_directory(resources.join("output_schemas"))?;
    let capabilities = ModelCapabilities::from_file(resources.join("models/capabilities.json"))?;
    tracing::debug!(model = ?model, connection = ?connection, "Example connection");
    let retry = RetryConfig::default();
    let setup = Setup {
        config,
        prompts,
        validators,
        content,
    };
    match connection.as_str() {
        "openai_subscription" => {
            tracing::info!("Restoring saved ChatGPT authorization from the OS credential store");
            let client = OpenAIChat::with_subscription(
                OpenAIConfig {
                    model: Some(model),
                    preferred_auth: Some(OpenAIAuthMode::Subscription),
                    api_key: None,
                },
                retry,
            )
            .await?;
            run_agent(client.with_model_capabilities(capabilities), setup).await
        }
        "openai_api_key" => {
            let client = OpenAIChat::with_api_key(
                OpenAIConfig {
                    model: Some(model),
                    preferred_auth: Some(OpenAIAuthMode::ApiKey),
                    api_key: Some(api_key("OPENAI_API_KEY")?),
                },
                retry,
            )?;
            run_agent(client.with_model_capabilities(capabilities), setup).await
        }
        "anthropic_api_key" => {
            let client = AnthropicChat::new(
                AnthropicConfig {
                    model: Some(model),
                    api_key: Some(api_key("ANTHROPIC_API_KEY")?),
                    max_tokens: 1024,
                    workspace_id: None,
                },
                retry,
            )?;
            run_agent(client.with_model_capabilities(capabilities), setup).await
        }
        _ => Err(usage_error()),
    }
}

/// Resolved resources and the user turn, shared by every connection.
struct Setup {
    config: AgentConfig,
    prompts: PromptRegistry,
    validators: OutputValidatorRegistry,
    content: UserContent,
}

fn api_key(variable: &str) -> Result<SecretString, Box<dyn Error>> {
    let value = std::env::var(variable)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("Set {variable}.")))?;
    Ok(SecretString::new(value)?)
}

/// Regular files only, size-checked from metadata before any bytes are read.
fn read_image(path: &Path) -> Result<ImageInput, Box<dyn Error>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Image paths must be regular files, not symbolic links or directories.",
        )
        .into());
    }
    if metadata.len() > ImageInput::MAX_BYTES as u64 {
        return Err(tachikoma_core::llm::ImageError::TooLarge.into());
    }
    Ok(ImageInput::from_bytes(fs::read(path)?)?)
}

async fn run_agent<L: LLMChat>(client: L, setup: Setup) -> Result<(), Box<dyn Error>> {
    let mut agent = ConfigurableAgent::new(
        setup.config,
        Arc::new(client),
        &setup.prompts,
        &setup.validators,
        vec![],
    )?;
    let outcome = agent.invoke(setup.content).await?;
    let turns = agent
        .history()
        .iter()
        .filter(|message| matches!(message, LLMMessage::Assistant(_)))
        .count();
    eprintln!("Model turns: {turns}");
    match outcome {
        AgentOutcome::Completed { tool_name, output } => {
            println!(
                "Completed via {tool_name}\n{}",
                serde_json::to_string_pretty(&output)?
            );
            Ok(())
        }
        AgentOutcome::Unsatisfactory { text } => {
            println!(
                "Model returned without a tool call:\n{}",
                text.as_deref().unwrap_or("<no text>")
            );
            Err(io::Error::other("Unsatisfactory: the model did not call a final tool.").into())
        }
    }
}

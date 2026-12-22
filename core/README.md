# Tachikoma core

Core provides a reusable agent library and a local provider setup page. A
`ConfigurableAgent` remembers its conversation and calls tools until it produces
a structured answer. The existing web prompt form remains a separate, stateless
text interface.

```text
main --> tachikoma_core::serve()
           |-- Config::from_env()     reads server configuration once
           |-- execution::ensure_ready()  local Docker + approved image
           +-- web                   local setup and stateless text invocation

Library caller --> ConfigurableAgent --> LLMChat::complete(history, tools)
                                            |
                         +------------------+-------------------+
                         |                                      |
                     OpenAIChat                            AnthropicChat
                  Responses API                          Messages API
                   |-- API key                            +-- API key
                   +-- ChatGPT subscription
```

## Docker startup prerequisite

Before binding HTTP, `serve()` checks a local Docker daemon and the reviewed
Python execution image. Rust core stays on the host. Startup creates no agent
containers and executes no generated Python. Library callers constructing a
`ConfigurableAgent` directly do not invoke this application startup check.

The public `ghcr.io/algorithme/base-execution-py3.x` image contains Python 3.13
from the Docker Official slim Debian image, bundled pip, and an owned workspace
for UID/GID `10001:10001`. Core supplies the execution launcher. NumPy and pandas
remain deferred. See the
[image maintenance guide](images/base-execution-py3.x/README.md) for build,
native smoke testing, publishing and reviewed digest promotion.

| Private model | Responsibility |
| --- | --- |
| `DockerEndpoint` | Validated local Unix socket or local Windows named pipe. |
| `ExecutionImage` | Compile-time approved GHCR image reference, pinned by digest. |
| `LinuxArchitecture` | Supported daemon/image architecture: AMD64 or ARM64. |
| `DockerPreflightError` | Safe configuration, connectivity, compatibility, timeout, pull or image-validation error. |

```text
serve() -> configuration -> local Docker connection + API negotiation
                                      |
                              Linux + native architecture
                                      |
                              inspect approved digest
                                  /         \
                             present        absent
                                |             |
                                |        pull from GHCR
                                |             |
                                +---- verify image
                                          |
                                  bind HTTP
                                          |
                           display private unlock code / ready

Any prerequisite failure -> actionable error / exit before HTTP
```

`DockerEndpoint::from_lookup()` resolves configuration without consulting Docker
CLI contexts or `DOCKER_HOST`. Defaults are `unix://$HOME/.docker/run/docker.sock`
on macOS, `unix:///var/run/docker.sock` on Linux and
`npipe:////./pipe/docker_engine` on Windows. Set `TACHIKOMA_DOCKER_HOST` to another
absolute local Unix socket or a pipe on the local Windows machine when needed,
including rootless Linux Docker. Remote TCP/HTTP/SSH endpoints are rejected;
there is no fallback to another daemon.

`ensure_ready()` coordinates `connect_local_docker()`,
`ensure_image_available()` and `validate_image()`. The adapter uses Bollard
0.21.1 with local pipe transports only, negotiates the API, and explicitly sends
that negotiated version in subsequent requests. The explicit URI modifier works
around Bollard 0.21.1 dropping its version prefix during URI construction.

The daemon check and individual requests have five-second deadlines. A missing
image is pulled once, by its exact approved digest and native architecture, with
a ten-minute overall download deadline. Other inspection errors do not trigger
downloads. Streamed errors fail preparation, and the image's repository digest,
Linux OS and architecture are verified before readiness. An approved cached
image needs no registry access. There is no image override through the environment.

Start Docker Engine or Docker Desktop yourself before starting core. Boot never
installs Docker, starts the daemon, builds images, creates containers, or prunes
other Docker resources. High-level readiness logs omit raw daemon/registry errors.
The private runtime performs its own container and worker checks before it
accepts generated source.

The fixture tests need no installed/running Docker daemon. A binary startup test
checks the actionable error and prerequisite-before-bind ordering. Native image
checks passed in Linux AMD64/ARM64 CI; live startup was verified on macOS ARM64
Docker Desktop, including an anonymous first pull and cached startup with image
downloads disabled. The Windows named-pipe transport is not yet live-validated.

## Private Python runtime

`execution::runtime::AgentRuntime` is private to core. No agent tool uses it yet.
The input-resource set is empty. Input copying, scientific packages, file tools,
artifact export and agent integration remain deferred.

A **session** owns one container and its temporary files. A **worker** is a Python
process for one request. The **launcher** is fixed code embedded in core. A
**supervisor** owns lifecycle tasks and admission reservations after callers drop.

`create()` checks the approved image, reserves admission and prepares a worker.
The keeper uses UID/GID 10000 in `/`. Each worker uses UID/GID 10001 in
`/workspace`. Isolated Python startup ignores workspace modules and user settings.
The launcher checks the actual Python version and imports `math`, `decimal`,
`fractions`, `statistics`, `itertools`, `csv` and `json` before it reports readiness.

The container has no network or host mounts. Its root is read-only. Writable paths
use **tmpfs**, a filesystem that stores files in memory. Docker drops capabilities,
disables output logging and restart, and enables automatic removal. The worker
checks cgroup v2 limits and mount limits before it accepts source.

The launcher installs **seccomp**, Linux's system-call filter, through `ctypes`.
It synchronizes the filter across threads. It denies new processes, executable
replacement, cross-process injection and alternate syscall interfaces. It permits
reviewed thread creation and checks the `clone3` fallback before readiness.

| Host limit | Value |
| --- | --- |
| Execution, including source transfer and compilation | 30 seconds |
| Container memory / memory plus swap | 128 MiB / 128 MiB |
| CPU / process and thread slots | One CPU / 32 slots |
| Source / each output stream | 64 KiB / 64 KiB |
| `/workspace` | 16 MiB, 4096 inodes |
| `/tmp` | 8 MiB, 1024 inodes |
| `/dev/shm` | 4 MiB, 256 inodes |
| Resident sessions per core process | Four |
| Preparation / individual Docker request | Five seconds |
| Image pull | Ten minutes |
| Keeper heartbeat / lease | Five seconds / 60 seconds |
| Orphan grace for never-started containers | 60 seconds |

An **inode** is a filesystem entry. The mount root also uses one inode.
Generated source cannot change these limits. Missing controls stop preparation.
`ExecutionPolicy` defines the fixed values in Rust. Core uses them for Docker
configuration and passes the launcher its settings as a command argument before
source transfer. Container inspection checks Bollard's typed response fields.

`execute_code()` serializes requests and sends source through standard input.
It drains both output streams while it transfers source. The result contains
exactly `std_out` and `std_err`. Empty streams and newlines are preserved. Invalid
UTF-8 bytes become replacement characters. Ordinary Python errors include their
type and message in `std_err`, without launcher traceback frames.

Healthy calls and ordinary Python errors retain files. Each call gets a fresh
interpreter. Core confirms worker exit before it prepares the next worker.
Timeouts, output overflow, observed resource failures, crashes, cancellation and
uncertain transport outcomes quarantine the session. Core removes its container
and never replays source. A later explicit call can create an empty session after
removal succeeds. `close()` cancels owned work and permanently closes the runtime.

Cleanup retains admission until Docker confirms removal, explicitly rejects
creation (HTTP 400/404/409) or, for a create without a returned ID, the grace
rule below applies. Failed cleanup keeps retrying under supervisor ownership
and reports a safe error to waiting callers. Ownership-verified IDs are retained
across retries; a deletion 404 for that ID confirms removal. An uncertain create
followed by a name-lookup 404 retains its reservation until the attempt is 60
seconds old; after that, any late-landing container is an orphan for
reconciliation, so the 404 releases it. Each `AgentRuntime::create` reconciles
first: it removes exited/dead owned containers and never-started (`created`)
owned containers whose Docker creation time is at least 60 seconds old. Younger,
future-dated or untimed `created` containers, live containers and unrelated
containers are preserved. A started keeper exits on input closure or lease
expiry. Runtime diagnostics contain safe metadata only.

The `created` age uses the daemon's timestamp against host time. A Docker VM
clock more than about 55 seconds behind the host can make a concurrent
preparation fail with a setup error while the skew lasts; it does not leak
containers or reservations. An orphan left by a crash is reclaimed by the first
runtime creation after it is 60 seconds old; a VM clock ahead of the host delays
that by the skew.

Run the checks from the repository root:

```sh
cargo test --locked -p tachikoma-core
cargo test --locked -p tachikoma-core --lib execution::runtime::tests::docker_ -- --ignored --test-threads=1
cargo clippy --locked -p tachikoma-core --all-targets -- -D warnings
cargo fmt --all -- --check
```

Normal tests use local Docker socket fixtures. Live tests are ignored by default.
Explicit live runs fail if Docker or required controls are missing. They use no
language-model calls or provider credentials. CI defines native Linux AMD64 and
ARM64 live-test jobs.

On 2026-10-17, all nine live tests passed on macOS ARM64 Docker Desktop through
the local Unix socket. The approved image reported Python 3.13.16. Native Linux
CI results for this runtime change remain pending. Windows named pipes and
cgroup v1 are not validated runtime platforms.

## Agent models and responsibilities

Here, **model** means a Rust data structure; an **LLM** is the remote language
model. A **model turn** is one call to the LLM, which can request several tools.
An **invocation** is one user request and all the model turns needed to handle it.

| Type | Responsibility |
| --- | --- |
| `AgentConfig` | System prompt source, Answer schema source, tool option metadata, final-tool names and maximum turns. |
| `PromptSource` / `OutputSchemaSource` | An asset reference or content supplied inline. |
| `ConfigurableAgent<L>` | Initialized configuration and the history for one conversation. |
| `AgentLoop` | Private, stateless service that applies the execution and stopping rules. |
| `AgentOutcome` | `Completed { tool_name, output }` or `Unsatisfactory { text }`. |
| `AgentError` | Invalid configuration/input, provider failure or exhausted turn limit. |
| `LLMRequest` / `LLMResponse` | Borrowed prompt/history/tool definitions sent to a client; returned text, tool calls and assistant replay data. |
| `LLMMessage` | User content (text and images), an assistant response, or a batch of tool results. |
| `UserContent` / `ContentPart` | One user turn as ordered `Text` and `Image` parts. `&str` and `String` convert to a single text part. Empty means no non-blank text and no image. |
| `ImageInput` / `ImageMediaType` | A PNG, JPEG, GIF or WebP image built with `ImageInput::from_bytes`, which detects the format from its bytes and rejects images over 20 MiB (`ImageError`). |
| `ModelCapabilities` | Which input and output modalities (text, image, audio, video) each model has, from a JSON allowlist file. |
| `AssistantReplay` | Original provider content retained for the next request, including opaque reasoning data. |
| `ToolDefinition` / `ToolCall` | A tool's name, description and input schema; one requested call with an ID and arguments. |
| `ToolSchemaMode` | Whether the provider should constrain tool arguments: `Auto` (default), `Off`, or `Required`. Local validation always runs. |
| `ToolResult` / `ToolError` | A result matched to its call ID, or a safe diagnostic the LLM can use to correct the call. |
| `Tool` / `AnswerTool` | A concurrent tool interface; the built-in `answer` tool validates and returns its input dictionary unchanged. |

`terminal_tools` means **final tools**, not shell commands. `answer` is registered
automatically and is the default final tool. Additional tools are supplied at
initialization. Each name must be unique; `answer` is reserved. Every configured
final tool must exist. Names contain 1-64 ASCII letters, digits, underscores or
hyphens.

```text
PromptRegistry                 OutputValidatorRegistry
 resolve(prompt)                resolve(schema)
       |                              |
       +----------- initialization ---+
                              |
                   +----------v---------------+
                   | ConfigurableAgent<L>     |
                   | owns: history, config    |
                   | invoke(&mut self, input) |
                   | history(), clear_history |
                   +------------+-------------+
                                | uses
                         +------v------+
                         | AgentLoop   |
                         | run()       |
                         +---+-----+---+
                             |     |
                   model call|     |tool execution
                             v     v
                         LLMChat   Tool *
                         complete  definition(), execute()
```

The LLM client owns credentials and HTTP connections. The agent owns conversation
state. Separate agents can share an `Arc` client and tool implementations while
keeping their histories independent. `invoke(&mut self, ...)` prevents overlapping
invocations on the same agent.

## Initialize and use an agent

Supply the resource directory explicitly. The checked-in `core/resources`
directory contains `templates/*.md` and `output_schemas/*.json`; a deployed
application must provide these assets at its chosen location. References are
top-level filenames without the extension, such as `default_agent` or `answer`.
Resource files must be regular files; symbolic links are rejected.

The example accepts an already configured client and performs no environment or
credential discovery itself. It is compiled as a documentation test and is not
executed by tests.

```rust,no_run
use std::{path::Path, sync::Arc};
use serde_json::json;
use tachikoma_core::{
    agent::{
        AgentConfig, AgentError, AgentOutcome, ConfigurableAgent,
        OutputSchemaSource, PromptSource,
        service::{OutputValidatorRegistry, PromptRegistry},
    },
    llm::LLMChat,
};

async fn explain_loop<L: LLMChat>(
    client: Arc<L>,
    resources: &Path,
) -> Result<AgentOutcome, AgentError> {
    let prompts = PromptRegistry::from_directory(
        resources.join("templates"),
        PromptSource::Reference("configurable_agent_prefix".into()),
    )?;
    let validators = OutputValidatorRegistry::from_directory(
        resources.join("output_schemas"),
    )?;
    let config = AgentConfig::new(
        PromptSource::Reference("default_agent".into()),
        OutputSchemaSource::Inline(json!({
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
            "additionalProperties": false
        })),
    );
    let mut agent = ConfigurableAgent::new(
        config, client, &prompts, &validators, vec![],
    )?;

    let _first = agent.invoke("Explain an agent loop briefly.").await?;
    let follow_up = agent.invoke("Make that explanation shorter.").await?;
    let _history = agent.history(); // Explicit access to sensitive conversation data.
    agent.clear_history();         // Next invocation starts a new conversation.
    Ok(follow_up)
}
```

Use `PromptSource::Inline(String)` for an inline prompt, or
`OutputSchemaSource::Reference("answer".into())` for the bundled Answer schema.
The prefix source is also configurable. Initialization combines the prefix,
configured final-tool names and agent prompt once. `AgentConfig::new` defaults to
`terminal_tools = ["answer"]` and `max_turns = 10`; set those fields before
constructing the agent to change them. A zero turn limit or empty final-tool list
is rejected.

Registries load immutable snapshots at startup. File changes do not alter an
existing registry or agent. Referenced prompts and compiled validators are shared;
inline schemas are compiled when resolved. There is no registry file access in
the loop and no remote registry implementation yet.

Schemas use JSON Schema Draft 2020-12 and must declare `"type": "object"` at their
root. References can point within the same schema document; external retrieval is
disabled. `format` is an annotation, not a validation check. The configured output
schema is the `answer` tool's input/output contract. Other tools have their own
input schemas; another final tool returns its own output without applying the
Answer schema.

### Agent profiles

Load a JSON profile with `AgentConfig::from_profile_file(path)?`. The bundled
[Default Agent profile](resources/agents/default.json) contains:

```json
{
  "system_prompt": {"file": "../templates/default_agent.md"},
  "tools": {
    "answer": {"output_schema": {"file": "../output_schemas/answer.json"}}
  },
  "terminal_tools": ["answer"],
  "max_turns": 10
}
```

All four top-level fields are required; unknown fields are rejected. The output
schema belongs in `tools.answer.output_schema`, which is required. Each prompt or
schema source contains exactly one `file` or `inline` field. Inline forms are
`{"inline": "Prompt text"}` for a prompt and `{"inline": {"type": "object"}}`
for a schema. Inline text is always literal, even if it resembles a path.

Relative paths resolve from the profile's directory, independently of the working
directory; absolute paths are also accepted. The profile and referenced files
must be regular files, not symlinks. Prompt files contain UTF-8 text; schema files
contain JSON objects. Loading reads each source into a snapshot: edits apply on
the next load without rebuilding, but do not alter an existing agent. Existing
Rust constructors and registry references continue to work.

`tools` is a dictionary of tool names to option objects. The loader resolves
Answer's `output_schema` into `AgentConfig.output_schema`; all option objects,
including nested values, remain in `AgentConfig.tools` as declared. Other options
are retained for future use. Declarations do not enable, disable or configure
runtime tools yet: Answer remains automatic and other tools still come from the
constructor. Editing this metadata after loading does not reconfigure the agent.

## Loop behavior

```text
invoke(input) --> append user message
                         |
                         v
                    call the LLM <----------------------------+
                         |                                    |
                  append assistant                            |
                         |                                    |
                   tool calls?                                |
                   /         \                                |
                 no           yes                             |
                 |             |                              |
         Unsatisfactory   final tool + any other call?         |
                            /                \                 |
                          yes                 no               |
                           |                   |               |
                 reject every call     validate each call     |
                 execute nothing       run valid calls        |
                           |           concurrently           |
                           +---------+---------+               |
                                     |                         |
                           append matching results            |
                                     |                         |
                          successful sole final tool?         |
                              /             \                  |
                            yes              no -- next turn --+
                             |
                         Completed

No completion after max_turns --> TurnLimitExceeded
Provider failure             --> AgentError::Provider
```

- A final tool must be the only call in that response. A mixed batch, two
  different final tools, or repeated calls to one final tool rejects the whole
  batch before execution. Every call receives a matching error for correction.
- Ordinary valid calls run concurrently. An unknown tool or invalid arguments
  receives an error while valid siblings can still run. Results are recorded in
  the model's call order, even when tools finish in a different order.
- Malformed JSON, schema failures and tool execution errors are returned to the
  model. A failed final-tool call does not finish the invocation. Tools are not
  automatically retried; the model can request a corrected call on another turn.
- Text without a tool call ends the invocation as `Unsatisfactory`, including
  an empty completed reply. The agent does not invent an `answer` call.
- The limit counts model turns, including turns spent correcting errors. The
  last allowed turn's tool batch is processed; a valid final call on that turn
  can still succeed. HTTP retry attempts are governed separately below.

History is retained after normal completion, an unsatisfactory reply, a provider
error or reaching the turn limit. Before awaiting tools, the loop installs a
result slot for every call. If the invocation future is dropped, completed results
remain and unresolved slots say the execution was interrupted with an unknown
outcome. The next invocation receives this history. Cancellation cannot promise
that an external side effect was undone. Tool implementations must support
concurrent calls and must not detach work from their returned futures.

## Provider clients and the web interface

All three existing connection modes support structured agent calls:

| Connection | Public constructor |
| --- | --- |
| OpenAI API key | `OpenAIChat::with_api_key(OpenAIConfig, RetryConfig)` |
| OpenAI ChatGPT subscription | `OpenAIChat::with_subscription(OpenAIConfig, RetryConfig).await` |
| Anthropic API key | `AnthropicChat::new(AnthropicConfig, RetryConfig)` |

Clients are in `tachikoma_core::clients::llm::{openai_client, anthropic_client}`;
configuration types are exported from the crate root. The first subscription
client restores authorization from the OS credential store. Independently
constructed clients in the same process share the current registration and
serialize token refresh, sign-in and disconnect. Use the setup page for initial
sign-in. Subscription requests never fall back to API billing.

`LLMChat::complete` takes a system prompt, caller-owned history and tool definitions.
Adapters retain original assistant content for replay: OpenAI response items,
including encrypted reasoning, or Anthropic content blocks, including thinking
signatures. History belongs to its selected provider and is not converted when
switching providers.

OpenAI's parser retains complete `response.output_item.done` items. If the final
`response.completed` event has an empty output array, those items supply the
response in their original index order. Nothing is dispatched until the whole
response completes successfully; partial deltas and interrupted streams cannot
execute tools.

Tool names, descriptions and original argument schemas are sent on every model
turn. ChatGPT subscription requests group functions in the `tachikoma` namespace,
as required by the [subscription tool contract](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations).
API-key requests keep flat function definitions. Returned namespace information
is checked before dispatch; the agent still sees the simple name `answer`.

Both clients default to `ToolSchemaMode::Auto`: enable provider strict tool
calling for a small list of known compatible models and schemas. The bundled
Answer schema with `gpt-6-luna` qualifies. Unknown models or unsupported schemas
use `strict: false`; DEBUG explains the choice for each numbered tool. Schema
documents are never rewritten, and all calls are still validated locally.

The automatic schema subset covers closed objects, typed arrays, primitive
values, nullable primitives and scalar enums. OpenAI requires every property to
be required; Anthropic also allows optional properties. More complex schemas
(including references, composition and additional constraints) keep non-strict
generation. The compatibility check applies conservative size limits and
Anthropic's combined request limits. The exact model list and checks live in
`clients/llm/{tool_schema,strict_schema}.rs`.

Use `client.with_tool_schema_mode(ToolSchemaMode::Off)` to disable provider
constraints, or `ToolSchemaMode::Required` to explicitly request strict mode for
every tool, including models and schemas outside the automatic subset. Required
lets the provider reject unsupported definitions; it never silently downgrades.
Import the enum from `tachikoma_core::llm`.

Strict tool calling constrains a called tool's arguments. It does **not** require
the model to call a tool. Both clients keep automatic tool selection and permit
parallel calls; a text-only response still yields `Unsatisfactory`. We use native
tool schemas rather than a separate JSON response format, because completion
requires calling a configured final tool.

### Images in prompts

`ConfigurableAgent::invoke` and `LLMChat::invoke` accept text or a `UserContent`
of text and image parts. Each client encodes the parts in the caller's order:
OpenAI as `input_text` and `input_image` (base64 data URL, `detail: "auto"`) and
Anthropic as `text` and base64 `image` blocks. Single-text content is sent exactly
as before. Place images before the question; providers recommend that layout, and
`basic_agent` follows it.

Images are not decoded or resized locally; both providers downscale large images
themselves. Limits enforced before any request: PNG, JPEG, GIF or WebP detected
from the bytes, 20 MiB per image in core, and 10 MB of base64 per image for
Anthropic (`LLMError::ImageTooLarge`). Animated GIFs are not detected: OpenAI
rejects them and Anthropic uses the first frame.

Model capabilities are an explicit allowlist. Before any network use, each client
checks the selected model and the whole history against its model capabilities.
Core requires text input and text output: a model not declared with both returns
`LLMError::Configuration` ("The selected model is not configured for text input
and output, which core requires."; HTTP 400 in the web form). A model not declared
to accept images, given a history with images, returns
`LLMError::UnsupportedImageInput`; images are never silently dropped. When either
image error rejects an agent's new input, that input is not kept in the agent's
history, so later invocations are unaffected. Clients use the bundled
`resources/models/capabilities.json` (compiled in), or a file loaded at runtime;
the server reads `TACHIKOMA_MODEL_CAPABILITIES_FILE` (see [Configuration](#configuration)):

```rust,ignore
let capabilities = ModelCapabilities::from_file("resources/models/capabilities.json")?;
let client = AnthropicChat::new(config, retry)?.with_model_capabilities(capabilities);
```

The file lists a provider `default` plus exact model IDs that override it. Each
entry has non-empty `input` and `output` lists of `text`, `image`, `audio` and
`video`, the vocabulary of OpenAI's model pages. The file may describe any model,
including ones core cannot call; the text check happens per request. Unknown
fields and modalities, symbolic links and non-files are rejected. Anthropic
documents text and image input and text output for all models, so its default
allows images. OpenAI defaults to text only. Its listed models were taken from
OpenAI's model pages on 2026-12-05 (`Input modalities: text, image`, `Output
modalities: text`). See [ADR 0002](docs/adrs/0002-model-capability-file.md).

shortcut: base64 images are resent with the whole history on every model turn (no
provider file upload); revisit when agents work with many or large images.

The existing `LLMChat::invoke` remains a stateless convenience method. The web form
uses it for text only: each request sends one user prompt with no history or
tools. OpenAI's stream is collected internally; both providers return a completed
`String`. Interrupted, refused, truncated and empty text-only responses return
errors. Initial HTTP 429, 503 and 529 rejections can be retried with bounded
exponential backoff and jitter. Transport failures and interrupted, refused or
truncated responses are not retried. Calls never switch billing methods.

## Run

To run the agent loop with your saved ChatGPT subscription:

```sh
cargo run --locked -p tachikoma-core --example basic_agent -- "<model-available-to-your-openai-account>" "What is 2 + 2?"
```

The example loads `resources/agents/default.json` and the resource registries
using the core manifest directory, before restoring credentials. Edit the profile
or its referenced files to change the next invocation. It registers only `answer`,
the default final tool. It prints the model-turn count,
final tool name and validated output dictionary. Without a task argument, it asks
"What is 2 + 2?". An error or an unsatisfactory response exits unsuccessfully.
The loop runs locally and sends the task to OpenAI using saved subscription
authorization; it cannot fall back to API-key billing. Sign in through the setup
page first if necessary, and stop the server before running the example so only
one process uses the saved subscription registration. Model selection comes from
the command argument.

Choose another connection with `--connection openai_api_key` (reads
`OPENAI_API_KEY`) or `--connection anthropic_api_key` (reads `ANTHROPIC_API_KEY`;
`max_tokens` 1024). These are the only environment settings the example reads.
Attach images with repeatable `--image PATH` flags; they are sent before the task,
and the task may be omitted. The example loads `resources/models/capabilities.json`,
so a model not listed with image input fails before any request:

```sh
cargo run --locked -p tachikoma-core --example basic_agent -- --connection anthropic_api_key --image ~/image.jpg "<claude-model>" "What is in this image?"
```

Image paths must be regular files; their size is checked before reading.

A successful run might print the following to standard output (wording can vary):

```text
Completed via answer
{
  "text": "4"
}
```

If the model returns without a tool call, the example prints its actual text
(or `<no text>`) before reporting `Unsatisfactory` and exiting with failure.
Use `--debug` below to inspect the instructions, advertised tools and response.

### Local setup page

The web form accepts text. Images are available through the library and
`basic_agent`. Start Docker and use a private interactive terminal at the
workspace root. Configure only the models you intend to use, then start core.

```sh
export TACHIKOMA_OPENAI_MODEL="<model-available-to-your-openai-account>"
export TACHIKOMA_ANTHROPIC_MODEL="<model-available-to-your-anthropic-account>"
cargo run --locked -p tachikoma-core
```

After binding, core displays an unlock code directly on the terminal. Keep it
private and avoid shared or recorded terminals. On Linux and macOS, standard
input must be attached to the writable controlling terminal. Windows requires
an attached console. Startup fails if core cannot deliver the code. Unattended
startup without a terminal is unsupported.

1. Open the exact address printed by core (default `http://127.0.0.1:3000/`).
2. Enter the code in **Unlock code** and press **Unlock**. Keep the code out
   of URLs, shell commands and logs.
3. Check the connection, model and billing method before pressing **Invoke**.
   Changing an environment setting requires restarting core.

The page clears the code field after submission. It keeps the resulting session
in this tab's `sessionStorage` so reloads and the sign-in return can reuse it.
With storage blocked, unlock again after navigation. Use the same code for
another tab while core is running. Restarting core invalidates every browser
session and generates a new code. This is separate from subscription sign-in.

For API-key access, supply `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` in core's
environment before launch. Keys are never entered into or returned to the web
page. API usage is billed separately from a ChatGPT or Claude subscription.

For OpenAI subscription access, choose **OpenAI · ChatGPT subscription** and
**Continue with ChatGPT**. The browser completes OpenAI's native authorization
flow and returns to core. Check the connected account before invoking.
**Disconnect** removes the subscription tokens and leaves the local tab unlocked.
If the session can no longer be renewed, you can still use **Disconnect** to
remove saved tokens without signing in again.

If core cannot save a subscription change, unlock the OS credential store and
choose **Retry ChatGPT sign-in**. If removal fails, choose **Retry Disconnect**
before restarting core. Previously saved credentials can remain in the store
until removal succeeds. If core reports that remote revocation was unconfirmed
after local removal, disconnect Tachikoma in ChatGPT Settings.

The page checks the account again after a disconnect attempt, a loss of
authorization or a credential-store error during **Invoke**. Subscription
**Invoke** stays disabled while status is unknown or changes are unsaved.
If the check fails, reload the page. If the session cannot be renewed, choose
**Continue with ChatGPT** to sign in again. If the account is connected
without plan permission, choose **Review ChatGPT authorization**. You can
still explicitly select a configured, separately billed API key.

Before refreshing, core removes the saved tokens while keeping the registration.
If that write fails, core sends no refresh request. Unlock the credential store
and retry. For a temporary provider outage, core restores the tokens for another
attempt. If the replacement cannot be read or verified, choose **Continue with
ChatGPT** to sign in again. You may also need to sign in again if core stops
before it can save the replacement. Subscription requests never switch to
API-key billing.

## Logging

Core emits structured events with `tracing`. The server and `basic_agent` example
install `tracing-subscriber` to print INFO, WARN and ERROR events to standard error.
The final answer remains on standard output. Logging is enabled automatically at
INFO; both executables filter out other dependencies' logs.

The example reports resource loading and credential restoration. Agent events
report initialization, invocation start, model requests and responses, tool
execution, rejected calls, completion and turn-limit failures. Each invocation has
a generated ID; concurrent tools have their own spans (groups of related events).
Events include turn numbers, counts, registered tool names and elapsed milliseconds.
HTTP retries report the status, next attempt and wait duration.

To display prompts, tool definitions, tool inputs/outputs and model answers, put
`--debug` before the model:

```sh
cargo run --locked -p tachikoma-core --example basic_agent -- --debug "gpt-6-luna" "What is 2+2"
```

DEBUG prints the effective system prompt (including the shared prefix and final
tool list), each new user input, and each available tool's name, description,
argument schema and final-tool status. It also prints each completed model
response's text and tool calls with their arguments. This includes answers returned through `answer`, even
when the model supplies no separate text. Malformed argument JSON is shown as
`<invalid JSON>` because the adapters do not retain the original malformed text.
These conversation fields are displayed without redaction. Images in user input
are logged as `image_count`, `image_media_types` and `image_bytes` only, never
as bytes or base64.
Each executed tool also logs `Tool input` with its validated JSON arguments and
`Tool output` with its returned JSON. These events include the invocation ID,
turn, call index and tool name. Failed executions report `Tool execution failed`
with the tool error; rejected calls do not produce execution input/output events.
DEBUG also includes the example's model/connection, individual HTTP attempts,
provider tool settings (including OpenAI's namespace), and the strict-schema
decision for each tool index. OpenAI logs completed output-item categories and
counts to distinguish an empty response from output carried by earlier stream
events, without printing opaque replay content. This is an explicit command option, independent of
Cargo's debug/release build profile.

INFO and higher levels omit conversation content. Authentication headers, stored
credentials, opaque provider replay/reasoning and provider call IDs are not added
to diagnostic events at any level. Tool inputs and outputs are shown as supplied
only at DEBUG. Retained history is not dumped; new prompts and responses are logged
as the invocation proceeds. The final answer is still printed explicitly as the
example's result on standard output.

The library does not install a global subscriber. Applications embedding core
choose their own subscriber, filtering and output destination. Enabling DEBUG for
`tachikoma_core` also enables content events; these use the separate
`tachikoma_core::agent::content` target, which callers can turn off while retaining
DEBUG timing/retry events. Core does not create log files. Tests capture events
from a fake model and tools to check default privacy and explicit DEBUG content.

## Configuration

All application environment reads live in `src/common/config.rs`.

| Variable | Meaning | Default |
| --- | --- | --- |
| `TACHIKOMA_PORT` | Local HTTP port, 1–65535 | `3000` |
| `TACHIKOMA_DOCKER_HOST` | Local Docker Unix socket or Windows pipe | OS-specific default above |
| `TACHIKOMA_LLM_PROVIDER` | Initial selection: `openai` or `anthropic` | Ask in setup |
| `TACHIKOMA_OPENAI_AUTH_MODE` | Initial OpenAI method: `api_key` or `subscription` | Ask in setup |
| `TACHIKOMA_OPENAI_MODEL` | OpenAI model available to the selected account | Unset |
| `OPENAI_API_KEY` | OpenAI API credential | Unset |
| `TACHIKOMA_ANTHROPIC_MODEL` | Anthropic model available to the selected account | Unset |
| `ANTHROPIC_API_KEY` | Anthropic API credential | Unset |
| `TACHIKOMA_ANTHROPIC_MAX_TOKENS` | Maximum generated tokens per Anthropic model call | `1024` |
| `ANTHROPIC_WORKSPACE_ID` | Workspace for an Anthropic multi-workspace key | Unset |
| `TACHIKOMA_LLM_MAX_RETRIES` | Retries after the first HTTP attempt; `0` disables retries | `2` |
| `TACHIKOMA_LLM_RETRY_INITIAL_DELAY_MS` | Initial backoff before jitter, in milliseconds | `500` |
| `TACHIKOMA_LLM_RETRY_MAX_DELAY_MS` | Backoff cap including jitter, in milliseconds | `5000` |
| `TACHIKOMA_LLM_TIMEOUT_MS` | Overall HTTP deadline across attempts, waits, and response reading, in milliseconds | `120000` |
| `TACHIKOMA_MODEL_CAPABILITIES_FILE` | Path to a model capability JSON file, relative to the working directory; empty means unset. An invalid file stops startup | Bundled `resources/models/capabilities.json` |

Missing credentials allow setup to load. Invocation requires the selected
provider's model and credentials. Nonempty malformed configuration is rejected
without printing secret values. API-key presence does not select API billing.

Setup starts with the configured connection when the choice is complete.
Otherwise it restores a compatible saved choice. With only `TACHIKOMA_LLM_PROVIDER=openai`,
setup accepts either saved OpenAI method and asks you to choose one if neither
is saved. Setting only `TACHIKOMA_OPENAI_AUTH_MODE` limits which saved OpenAI
method can be restored and still allows a saved Anthropic choice. You can change
the selection manually. Returning from ChatGPT sign-in shows the subscription.

The server's retry settings are shared by both providers and loaded once at startup.
With the defaults there are at most three HTTP attempts per model call. Backoff doubles on each
retry, adds jitter, and is capped by the configured maximum. A valid
`Retry-After` header (seconds or HTTP date) sets a minimum wait and may exceed
that cap. If the required wait cannot fit the remaining deadline, the last HTTP
error is returned without another attempt. Malformed headers use normal backoff.

Delay values and the timeout must be positive integers, with
`initial delay <= maximum delay <= timeout`; the timeout is limited to one hour.
The deadline begins after credential acquisition and does not change OAuth
registration or refresh behavior. Response reading stays outside the retry loop,
so a timeout or broken response stream cannot restart generation. HTTP transport
retries remain disabled to avoid multiplying attempts.

## Module boundaries

- `main.rs`: thin executable that calls the library's `serve()` function.
- `lib.rs`: public library modules, configuration exports and server startup.
- `execution/`: private Docker preparation, Python launcher, session supervisor and runtime tests.
- `images/base-execution-py3.x/`: trusted image build, smoke check, maintenance guide and approved published reference.
- `agent/models.rs`: configuration, prompt/schema sources, outcomes and errors.
- `agent/profile.rs`: runtime JSON profile loading and profile-relative file resolution.
- `agent/configurable_agent.rs`: initialization, tool registration and owned history.
- `agent/service/agent_loop.rs`: model/tool rounds, batch rules and completion.
- `agent/service/{prompt_registry,output_validator_registry}.rs`: prompt snapshots and compiled schema lookup.
- `agent/tool/`: the `Tool` interface and built-in `AnswerTool`.
- `resources/`: runtime agent profiles, prompt templates, output schemas and `models/capabilities.json`, loaded explicitly (the capability file is also compiled in as the default).
- `common/config.rs`: immutable server/provider/Docker configuration and redacted API keys.
- `llm/mod.rs`: `LLMChat`, safe errors, bounded HTTP reads and client policy.
- `llm/models/`: provider-independent models by domain: `conversation.rs` (messages, request/response), `content.rs` (user content parts), `image.rs` (validated images) and `tools.rs` (tool definitions, calls and results).
- `llm/capabilities.rs`: model capability file loading, lookup and the text and image fail-fast checks.
- `llm/retry.rs`: BackON retry policy, `Retry-After` parsing and shared HTTP deadline.
- `clients/llm/openai_client.rs`: explicit OpenAI authentication choice and Responses SSE parsing.
- `clients/llm/anthropic_client.rs`: Anthropic message/tool encoding and response parsing.
- `clients/llm/{tool_schema,strict_schema}.rs`: strict-mode selection and conservative schema compatibility checks without rewriting schemas.
- `auth.rs`: OpenAI OAuth, token validation, refresh, persistence and disconnect.
- `web.rs`: local setup/status/login/invoke routes and browser request protection.
- `web/`: small HTML/CSS/JavaScript interface; model output is rendered as text.

Subscription tokens are kept in the OS credential store, separately from
configuration; the implementation does not fall back to plaintext files. Run
one core process per OS user for the saved subscription registration. This first
version keeps one ChatGPT account/workspace registration, including after
disconnect, so subsequent sign-ins return to that identity. A working OS
credential store is required for subscription access; API-key access remains
available without it. On Linux this requires a Secret Service implementation.

The server binds only to `127.0.0.1` and checks the exact Host. The browser
and OAuth callback omit the default HTTP port 80 and include other ports.
The page sends the unlock code to `GET /api/session` in a header. Status and
account actions require the separate session header. POSTs also require the
exact Origin and CSRF token.
Local API requests use the `same-origin` referrer policy and reject redirects.
External navigation sends no referrer. The OAuth callback verifies an owner-started
attempt using single-use state and PKCE and grants no browser session. Provider
credentials and error bodies stay out of UI responses and logs. OpenAI requests use
`store: false`; prompts and agent history are still sent to the chosen provider and
subject to its data policies. Agent history is held in memory, with no disk
persistence, automatic size limit or compression. Clear history explicitly when
needed; provider context-limit errors are returned to the caller.
`history()` explicitly exposes sensitive
content to its owner; conversation/configuration `Debug` output is redacted.
`clear_history()` drops the agent's history but does not undo tool effects. The
stateless web form retains no server-side conversation. The browser may save the
nonsecret connection preference.

## Verification

Run these checks from the workspace root.

```sh
npm run fmt:check
npm run check
npm run lint
npm test
```

`npm test` runs the locked Rust workspace tests and the shipped browser script
with Node's test runner. Run `node --test core/tests/web_app.test.mjs` to check
the browser script alone. The tests use scripted LLMs, local HTTP servers, fake
API keys, test JWTs and in-memory credential storage. They cover owner access,
OAuth, refresh rotation, tool correction, final-tool exclusivity, turn
limits, concurrent completion order, interruption and retained history, provider
replay, resource loading and schema validation. Documentation examples are compiled
without execution. Tests do not call provider services or use your OS-stored
credentials.

Wire contracts: [OpenAI subscription sign-in](https://developers.openai.com/siwc/token-sharing-open-source/sign-in),
[OpenAI subscription inference](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference),
[Anthropic authentication](https://platform.claude.com/docs/en/manage-claude/authentication).

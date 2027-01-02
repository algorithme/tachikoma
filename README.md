# Tachikoma

Tachikoma is a personal AI agent.

The Rust server provides a local setup page where you choose a provider and billing method and send independent text prompts.

## Prerequisites

- Install Rust through [rustup](https://rustup.rs/), including the native build tools required for your platform. On macOS, install the Xcode Command Line Tools with `xcode-select --install` if needed.
- Install [Node.js 24 LTS](https://nodejs.org/en/download), which includes npm. npm runs the root commands; the server itself is a Rust executable.
- For the web app, start Docker Engine or Docker Desktop and use a private interactive terminal. See the [Docker startup prerequisite](core/README.md#docker-startup-prerequisite).

From the repository root, run:

```sh
rustup show
```

The checked-in `rust-toolchain.toml` selects Rust **1.98.1** and installs its minimal toolchain plus `rustfmt` and `clippy` when needed. The first build also downloads the Rust dependencies recorded in `Cargo.lock`. These initial downloads require internet access. No `npm install` is needed: there are no npm dependencies.

## Run locally

To send prompts, [configure a model and credentials](core/README.md#local-setup-page) for the provider you want to use. You can open setup without credentials. From a private terminal at the repository root, run

```sh
npm run dev
```

1. Wait for the Docker check and the listening message. Core displays an **unlock code** directly on your terminal. Keep the code private. On macOS and Linux, leave standard input attached to the writable controlling terminal. On Windows, keep the console attached. Core exits if it cannot display the code privately.
2. Open the printed address, normally **http://127.0.0.1:3000/**. Enter the code in **Unlock code** and select **Unlock**. Never put the code in a URL or command line.
3. Choose a connection and verify the model before pressing **Invoke**. API keys use separately billed API access. ChatGPT subscription requests never switch to API-key billing.

The tab can stay unlocked across reloads and ChatGPT sign-in. If prompted again, use the same code while that server is running. **Ctrl+C** stops core. Restarting invalidates the code and browser sessions and gives you a new code. Your saved subscription remains in the OS credential store until you disconnect or need to sign in again.

Use a different port on macOS or Linux:

```sh
TACHIKOMA_PORT=4000 npm run dev
```

Then open **http://127.0.0.1:4000/**. Core binds exclusively to `127.0.0.1`; it is accessible from your own machine.

`TACHIKOMA_PORT` defaults to `3000` only when unset. If supplied, it must be an integer from `1` through `65535`. Empty, malformed, zero, out-of-range, and non-Unicode values fail with an error and a nonzero exit status. A port already in use also causes startup to fail; choose another port or stop the process occupying it.

To inspect the response from another terminal:

```sh
curl -i http://127.0.0.1:3000/
```

Expect HTTP `200`, `Content-Type: text/html; charset=utf-8`, and the **Unlock Tachikoma** form. A request to `/api/status` without an authorized session returns HTTP `403`.

To build and launch the standalone executable:

```sh
npm run build
./target/release/tachikoma-core
```

The HTML, CSS and JavaScript are embedded at compile time. After editing `core/web/`, restart `npm run dev` or rebuild the release executable and unlock with the new code.

## Project organization

```text
tachikoma/
|-- Cargo.toml                  Rust workspace; core is its only member
|-- Cargo.lock                  Resolved Rust dependencies, tracked in Git
|-- rust-toolchain.toml         Compiler and tooling versions
|-- package.json                Root commands; no npm dependencies
|-- README.md                   Setup, behavior, and structure
|-- .github/workflows/ci.yml    Formatting, linting, and tests
|-- core/
|   |-- Cargo.toml              Binary package: tachikoma-core
|   |-- src/
|   |   |-- common/
|   |   |   |-- mod.rs          Exposes the config module
|   |   |   `-- config.rs       Configuration, port parsing, parser test
|   |   |-- main.rs             Startup and server lifecycle
|   |   `-- web.rs              Router, HTML handler, route test
|   `-- web/
|       `-- index.html          HTML embedded by include_str!
`-- tachikoma-ext/
    `-- README.md              Optional future TypeScript VS Code client
```

The root is a virtual Cargo workspace using resolver `3`. It owns the shared lockfile and `target/` build directory. `core` is a single unpublished Rust binary package using edition **2024**, **Axum 0.8.9** for HTTP routing, and **Tokio 1.53.1** for asynchronous execution. Axum enables only `http1` and `tokio`; Tokio enables `macros`, `net`, and `rt-multi-thread`. Tower `0.5` with `util` is used only in tests.

The root build currently builds core. `tachikoma-ext` reserves a location for an optional future TypeScript Visual Studio Code client; it has no package, implementation, or build step yet, and no connection protocol has been selected. Tokio is the asynchronous runtime for the server; Tachikoma's agent capabilities are still to be implemented.

```text
Terminal                         core process
   |                                  |
   | npm run dev                      |
   +--------------------------------->|
   |                        Config::from_env() -> validated settings
   |                        check local Docker and approved image
   |                        config.bind_addr() -> local address
   |                        bind 127.0.0.1:port
   |<----------------------- display private unlock code
   |<----------------------- print listening URL
                                      |
Browser                               |
   | GET /                            |
   +--------------------------------->|
   |                        router -> index()
   |<----------------------- 200 + embedded HTML
   | GET /api/session with unlock code in header
   |<----------------------- launch session
   | GET /api/status with session in header
   |<----------------------- settings and CSRF token
```

## Models and functions

`common::config::Config` is the single settings struct. It stores a private `port: u16` validated during construction. `main` loads and owns the configuration once before binding the listener. There are no domain models yet.

| Type | Responsibility |
| --- | --- |
| `common::config::Config` | Server settings, visible within core; keeps the validated port private |
| `u16` | Port number, validated to exclude zero |
| `std::net::SocketAddr` | IPv4 loopback address and configured port returned by `Config::bind_addr` |
| `tokio::net::TcpListener` | Bound local network listener |
| `axum::Router` | Registered HTTP routes |
| `axum::response::Html<&'static str>` | Embedded HTML response |
| `std::io::Result<T>` | Configuration and server success/error result |

| Function | Responsibility |
| --- | --- |
| `tachikoma_core::serve()` | Load configuration, check Docker, bind the listener, deliver the unlock code and serve |
| `Config::from_env() -> io::Result<Self>` | Read `TACHIKOMA_PORT`, validate it, and construct the settings |
| `Config::bind_addr(&self) -> SocketAddr` | Combine IPv4 loopback (`127.0.0.1`) with the configured port |
| `parse_port(value: Option<&str>) -> io::Result<u16>` | Apply the default or validate an explicit port; private to the config module and independent of the environment |
| `web::build_router` | Register the public assets, session exchange, protected account routes and OAuth callback |
| `async index() -> Html<&'static str>` | Return embedded HTML; private to the web module |

Ctrl+C uses the operating system's normal process termination behavior. There is no custom shutdown handler.

## Commands and checks

Run these commands from the repository root:

| Command | Underlying command |
| --- | --- |
| `npm run dev` | `cargo run --locked -p tachikoma-core` |
| `npm run build` | `cargo build --workspace --release --locked` |
| `npm run check` | `cargo check --workspace --all-targets --locked` |
| `npm run lint` | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| `npm run fmt` | `cargo fmt --all` |
| `npm run fmt:check` | `cargo fmt --all -- --check` |
| `npm test` | `cargo test --workspace --locked && node --test core/tests/web_app.test.mjs` |

`--locked` requires Cargo to use the committed dependency resolution without changing it. `npm run fmt` reformats the Rust source; `npm run fmt:check` checks formatting without editing it.

The Rust tests use local fixtures for session checks, provider selection and subscription rotation. The Node tests run the shipped JavaScript through unlock, invocation, sign-in and disconnect. Run the workspace checks from the repository root.

```sh
npm run fmt:check
npm run check
npm run lint
npm test
```

GitHub Actions runs `npm run fmt:check`, `npm run lint` and `npm test` in one Ubuntu job on pushes and pull requests. The standalone `npm run check` is an additional local check. The job uses read-only repository permissions, Node 24 and the Rust toolchain selected by `rust-toolchain.toml`. npm caching is disabled because there are no npm dependencies.

## Future direction

Future work includes collaboration with local and remote agents through messaging, forums, and tools developed by the agent community. These capabilities are not implemented yet.

Visual Studio Code remains an optional future client, with its placeholder in `tachikoma-ext`.

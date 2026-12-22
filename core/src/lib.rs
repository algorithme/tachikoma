#![doc = include_str!("../README.md")]

use std::{
    fs::File,
    io::{self, IsTerminal, Write},
    net::SocketAddr,
};

use tokio::net::TcpListener;

pub mod agent;
mod auth;
pub mod clients;
mod common;
mod execution;
pub mod llm;
mod web;

pub use auth::AuthError;
pub use common::config::{
    AnthropicConfig, OpenAIAuthMode, OpenAIConfig, RetryConfig, SecretString,
};

/// Run the existing local setup and stateless text-invocation application.
pub async fn serve() -> io::Result<()> {
    let config = common::config::Config::from_env()?;
    execution::ensure_ready(&config.docker)
        .await
        .map_err(|error| io::Error::other(error.to_string()))?;
    let address = config.bind_addr();
    let listener = TcpListener::bind(address).await.map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not bind http://{address}/: {error}"),
        )
    })?;
    let address = listener.local_addr()?;
    let bootstrap = SecretString::new(auth::random_secret())?;
    display_unlock_code(address, &bootstrap).map_err(|_| {
        io::Error::other(
            "Cannot display the unlock code. Start Tachikoma from a private interactive terminal.",
        )
    })?;
    let app = web::build_router(config.llm, address, bootstrap, None)?;
    println!("Tachikoma core listening on http://{address}/");
    axum::serve(listener, app).await
}

#[cfg(unix)]
fn owner_terminal() -> io::Result<File> {
    use std::os::fd::{AsFd, AsRawFd};

    // On Linux and macOS tcgetpgrp requires the caller's controlling terminal.
    // The function accepts any descriptor and reports invalid ones with -1.
    unsafe extern "C" {
        safe fn tcgetpgrp(fd: std::ffi::c_int) -> std::ffi::c_int;
    }
    let terminal = io::stdin().as_fd().try_clone_to_owned()?;
    if tcgetpgrp(terminal.as_raw_fd()) < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(terminal.into())
}

#[cfg(windows)]
fn owner_terminal() -> io::Result<File> {
    File::options().read(true).write(true).open(r"\\.\CONOUT$")
}

fn display_unlock_code(address: SocketAddr, code: &SecretString) -> io::Result<()> {
    // Never send the code to stdout or stderr, even if either looks interactive.
    let mut terminal = owner_terminal()?;
    if !terminal.is_terminal() {
        return Err(io::ErrorKind::NotConnected.into());
    }
    writeln!(
        terminal,
        "Tachikoma unlock code for http://{address}/\n{}",
        code.expose()
    )
}

//! iphonectl: let an AI agent drive an iOS 27+ iPhone over USB or Wi-Fi.

#[cfg(not(unix))]
compile_error!(
    "iphonectl talks to usbmuxd over a Unix socket, so it only runs on macOS and Linux."
);

mod apps;
mod ax;
mod ddi;
mod device;
mod hid;
mod http;
mod keyboard;
mod link;
mod live;
mod location;
mod marks;
mod mcp;
mod phone;
mod refs;
mod screen;
mod shortcuts;
mod text;
mod tls;
mod token;
mod tunnel;
mod video;
mod viewer;
mod worker;

use std::{
    io::IsTerminal,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    time::SystemTime,
};

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use idevice::usbmuxd::Connection;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::prelude::*;

use crate::tunnel::Tunnel;

/// The address `serve` listens on unless told otherwise. Reach it through an SSH tunnel from other machines.
const DEFAULT_LISTEN: &str = "127.0.0.1:8765";

#[derive(Parser)]
#[command(version, about, arg_required_else_help = true)]
struct Cli {
    /// The iPhone to use, by UDID, when more than one is attached.
    #[arg(long, global = true)]
    udid: Option<String>,

    /// How much to log, to standard error.
    #[arg(long, global = true, value_enum, default_value_t = LogLevel::Info)]
    log_level: LogLevel,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the iPhones usbmuxd can reach, over USB or Wi-Fi.
    List,
    /// Pair with the iPhone if needed, then get it ready to be controlled.
    Setup,
    /// Run the server in the foreground: MCP for agents, and the viewer for people.
    Serve {
        /// The address to listen on.
        #[arg(long, default_value = DEFAULT_LISTEN)]
        listen: SocketAddr,
        /// Serve HTTPS, with a self-signed certificate made for this run unless --tls-cert and --tls-key are
        /// given. Needed for the viewer's video on any address but localhost.
        #[arg(long)]
        tls: bool,
        /// A PEM file with the certificate chain to serve HTTPS with. Turns on --tls.
        #[arg(long, requires = "tls_key", value_name = "PATH")]
        tls_cert: Option<PathBuf>,
        /// A PEM file with the private key for --tls-cert.
        #[arg(long, requires = "tls_cert", value_name = "PATH")]
        tls_key: Option<PathBuf>,
        /// Also reach the iPhone over Wi-Fi when it isn't plugged in. Turns on the iPhone's Wi-Fi connections
        /// whenever it is, as Finder's "Show this iPhone when on Wi-Fi" does.
        #[arg(long)]
        wifi: bool,
    },
    /// Print the access token for MCP clients.
    Token {
        /// Replace the token. A running server switches to the new one and signs every viewer out.
        #[arg(long)]
        new: bool,
    },
    /// Print a one-time link to watch and control the iPhone in a browser.
    View {
        /// The address the server listens on.
        #[arg(long, default_value = DEFAULT_LISTEN)]
        listen: SocketAddr,
        /// The server uses HTTPS.
        #[arg(long)]
        tls: bool,
        /// The host name to put in the link instead of the address, when the server's certificate names one,
        /// such as mac.tailnet.ts.net.
        #[arg(long, value_name = "NAME")]
        host: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl From<LogLevel> for LevelFilter {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Error => LevelFilter::ERROR,
            LogLevel::Warn => LevelFilter::WARN,
            LogLevel::Info => LevelFilter::INFO,
            LogLevel::Debug => LevelFilter::DEBUG,
            LogLevel::Trace => LevelFilter::TRACE,
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // Our own logs at the chosen level. Libraries only speak up about problems, or they drown ours out.
    let filter = Targets::new()
        .with_target(env!("CARGO_CRATE_NAME"), LevelFilter::from(cli.log_level))
        .with_default(LevelFilter::WARN);
    let output = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_ansi(std::io::stderr().is_terminal());
    tracing_subscriber::registry().with(output.with_filter(filter)).init();

    let udid = cli.udid.as_deref();
    match cli.command {
        Command::List => list().await,
        Command::Setup => setup(udid).await,
        Command::Serve { listen, tls, tls_cert, tls_key, wifi } => {
            let tls = match (tls_cert, tls_key) {
                (Some(cert), Some(key)) => Some(tls::load(&cert, &key).await?),
                _ if tls => Some(tls::generate(listen).await?),
                _ => None,
            };
            http::serve(phone::Phone::new(cli.udid, wifi), listen, tls).await
        }
        Command::Token { new } => token(new),
        Command::View { listen, tls, host } => view(listen, tls, host),
    }
}

async fn list() -> Result<()> {
    let devices = device::list().await?;
    if devices.is_empty() {
        println!("No iPhone is attached over USB or reachable over Wi-Fi.");
    }
    for d in devices {
        let over = if d.connection_type == Connection::Usb { "USB" } else { "Wi-Fi" };
        println!("{}  {over}", d.udid);
    }
    Ok(())
}

async fn setup(udid: Option<&str>) -> Result<()> {
    let device = device::find(udid, false).await?;
    if !device.trusts_this_computer().await? {
        println!("Tap \"Trust\" on the iPhone and enter its passcode.");
        device.pair().await?;
        println!("Paired.");
    }

    let info = device.info().await?;
    println!("{} ({}, iOS {})", info.name, info.model, info.ios_version);
    if info.ios_major() < device::MIN_IOS {
        bail!(
            "iphonectl needs iOS {} or later, and this iPhone runs iOS {}",
            device::MIN_IOS,
            info.ios_version
        );
    }

    if !device.developer_mode_enabled().await? {
        device.reveal_developer_mode().await?;
        bail!(
            "Developer Mode is off. On the iPhone, open Settings > Privacy & Security > Developer Mode, turn it \
             on and restart when asked. Then run `iphonectl setup` again."
        );
    }
    println!("Developer Mode is on.");

    let mut tunnel = Tunnel::open(&device).await?;
    if !ddi::is_mounted(&mut tunnel).await? {
        println!(
            "Mounting the developer disk image. This usually takes a few seconds, but can take minutes."
        );
        ddi::mount(&mut tunnel).await?;
    }
    println!("Ready. Start the server with `iphonectl serve`.");
    Ok(())
}

fn token(new: bool) -> Result<()> {
    let path = token::path()?;
    let value = if new { token::replace(&path)? } else { token::load_or_create(&path)? };
    println!("{value}");
    if new {
        // On standard error, so a script reading the token from standard output gets only the token.
        eprintln!(
            "A running server uses the new token from now on, and has signed out every viewer."
        );
        eprintln!("Update the token in your MCP clients.");
    }
    Ok(())
}

fn view(mut listen: SocketAddr, tls: bool, host: Option<String>) -> Result<()> {
    // A server listening on every address is reached at this machine's own; browsers refuse 0.0.0.0.
    if listen.ip().is_unspecified() {
        listen.set_ip(if listen.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    let value = token::load_or_create(&token::path()?)?;
    let code = token::link_code(&value, SystemTime::now());
    let minutes = token::LINK_LIFETIME.as_secs() / 60;
    println!("Open this link to watch the iPhone. It works once, within {minutes} minutes:");
    let scheme = if tls { "https" } else { "http" };
    let address = match host {
        Some(host) => format!("{host}:{}", listen.port()),
        None => listen.to_string(),
    };
    println!("{scheme}://{address}/view?code={code}");
    Ok(())
}

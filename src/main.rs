use quikcast::server::Server;
use std::{path::PathBuf, process::ExitCode};

const USAGE: &str = "Usage: quikcast [--config PATH] [--check]

Options:
  --config PATH   Configuration file (or set QUIKCAST_CONFIG)
  --check         Validate the configuration, then exit without starting
  -h, --help      Show this help
  -V, --version   Show the version

Signals:
  SIGHUP          Reload the configuration
  SIGINT, SIGTERM Shut down gracefully";

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("quikcast: {error}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = None;
    let mut check = false;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--config" {
            if path.is_some() {
                return Err("--config given more than once".into());
            }
            path = Some(PathBuf::from(
                args.next().ok_or("--config requires a path")?,
            ));
        } else if arg == "--check" || arg == "check-config" {
            check = true;
        } else if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return Ok(());
        } else if arg == "--version" || arg == "-V" {
            println!("quikcast {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        } else {
            return Err(format!("unknown argument {arg:?}\n\n{USAGE}").into());
        }
    }
    let path = match path {
        Some(path) => path,
        None => PathBuf::from(
            std::env::var_os("QUIKCAST_CONFIG").ok_or("use --config PATH or QUIKCAST_CONFIG")?,
        ),
    };
    if check {
        // Same validation, secret/list/database loading and snapshot preparation
        // as startup, without binding any socket.
        let server = Server::from_path(&path)?;
        println!("{}: configuration ok", path.display());
        let required = server.required_descriptors();
        match quikcast::descriptors::nofile() {
            Ok(limit) if limit.hard < required => println!(
                "warning: open-file hard limit {} is below the {required} descriptors limits.max_connections needs; raise nofile or lower limits.max_connections",
                limit.hard
            ),
            Ok(limit) if limit.soft < required => println!(
                "note: open-file soft limit {} is below {required}; quikcast raises it to the hard limit {} at startup",
                limit.soft, limit.hard
            ),
            _ => {}
        }
        drop(server);
        return Ok(());
    }
    let server = Server::from_path(&path)?;
    let required = server.required_descriptors();
    let filter = tracing_subscriber::EnvFilter::try_new(server.log_filter())?;
    let logging = quikcast::logging::NonBlockingLog::stdout(server.metrics())?;
    tracing_subscriber::fmt()
        .compact()
        .with_target(false)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_writer(logging)
        .with_env_filter(filter)
        .try_init()
        .map_err(|error| format!("logging initialization failed: {error}"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        #[cfg(unix)]
        let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
        let server=server.bind().await?;
        let server = match quikcast::descriptors::raise_soft_limit(quikcast::descriptors::PREFERRED_SOFT_LIMIT.max(required)) {
            Ok(limit) => {
                tracing::info!(open_files_soft=limit.soft,open_files_hard=limit.hard,required_descriptors=required,"open-file limit");
                server.with_descriptor_limit(limit.soft)
            }
            Err(error) => {
                tracing::warn!(%error,"could not determine or raise the open-file limit");
                server
            }
        };
        tracing::info!(listen=%server.address()?,admin_listen=%server.admin_address()?,"quikcast accepting connections");
        let shutdown=server.shutdown_token();
        let reload = server.reload_handle();
        // Register before serving, so HUP never retains its default exit action.
        #[cfg(unix)]
        let reloading = async move {
            while hup.recv().await.is_some() {
                let _ = reload.reload().await;
            }
        };
        #[cfg(not(unix))]
        let reloading = async move { let _ = reload; std::future::pending::<()>().await };
        tokio::pin!(reloading);
        let run=server.run();tokio::pin!(run);
        let stop = signal(); tokio::pin!(stop);
        tokio::select! {
            result=&mut run=>result,
            result=&mut stop=>{result?;shutdown.cancel();run.await},
            _=&mut reloading=>Err(quikcast::error::Error::StateUnavailable),
        }
    })?;
    Ok(())
}

async fn signal() -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {result=tokio::signal::ctrl_c()=>result,_=term.recv()=>Ok(())}
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}

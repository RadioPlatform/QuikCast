use quikcast::server::Server;
use std::{path::PathBuf, process::ExitCode};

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
    let mut args = std::env::args_os().skip(1);
    let path = match args.next() {
        Some(flag) if flag == "--config" => {
            PathBuf::from(args.next().ok_or("--config requires a path")?)
        }
        None => PathBuf::from(
            std::env::var_os("QUIKCAST_CONFIG").ok_or("use --config PATH or QUIKCAST_CONFIG")?,
        ),
        _ => return Err("usage: quikcast --config PATH".into()),
    };
    if args.next().is_some() {
        return Err("unexpected command-line argument".into());
    }
    let server = Server::from_path(&path)?;
    let filter = tracing_subscriber::EnvFilter::try_new(server.log_filter())?;
    let logging = quikcast::logging::NonBlockingLog::stdout(server.metrics())?;
    tracing_subscriber::fmt()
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

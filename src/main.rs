use quikcast::server::Server;
use std::{path::PathBuf, process::ExitCode};

const USAGE: &str = "Usage: quikcast [--config PATH] [--check]
       quikcast [--config PATH] --explain --ip ADDRESS [--mount PATH] [--ua TEXT]
                [--country CC] [--asn N] [--source] [--referer URL] [--host NAME]
                [--header \"NAME: VALUE\"]... [--query TEXT] [--kind KIND]
                [--rate N] [--ip-listeners N] [--mount-listeners N]
                [--server-listeners N] [--time HH:MM] [--day DAY]

Options:
  --config PATH   Configuration file (or set QUIKCAST_CONFIG)
  --check         Validate the configuration, then exit without starting
  --explain       Show how the rules file treats one visitor, then exit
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
    let mut explain = false;
    let mut query = quikcast::server::ExplainQuery::default();
    let mut ip = None;
    let mut args = std::env::args_os().skip(1);
    let text = |args: &mut std::iter::Skip<std::env::ArgsOs>,
                flag: &str|
     -> Result<String, Box<dyn std::error::Error>> {
        args.next()
            .ok_or_else(|| format!("{flag} requires a value"))?
            .into_string()
            .map_err(|_| format!("{flag}: not valid UTF-8").into())
    };
    while let Some(arg) = args.next() {
        if arg == "--explain" {
            explain = true;
        } else if arg == "--ip" {
            ip = Some(
                text(&mut args, "--ip")?
                    .parse::<std::net::IpAddr>()
                    .map_err(|_| "--ip: invalid IP address")?,
            );
        } else if arg == "--ua" {
            query.ua = text(&mut args, "--ua")?;
        } else if arg == "--mount" {
            query.mount = text(&mut args, "--mount")?;
        } else if arg == "--country" {
            query.country = Some(text(&mut args, "--country")?);
        } else if arg == "--asn" {
            query.asn = Some(text(&mut args, "--asn")?);
        } else if arg == "--source" {
            query.source = true;
        } else if arg == "--referer" {
            query.referer = Some(text(&mut args, "--referer")?);
        } else if arg == "--host" {
            query.host = Some(text(&mut args, "--host")?);
        } else if arg == "--header" {
            query.headers.push(text(&mut args, "--header")?);
        } else if arg == "--query" {
            query.query = text(&mut args, "--query")?;
        } else if arg == "--kind" {
            query.kind = Some(text(&mut args, "--kind")?);
        } else if arg == "--time" {
            query.time = Some(text(&mut args, "--time")?);
        } else if arg == "--day" {
            query.day = Some(text(&mut args, "--day")?);
        } else if let Some(field) = [
            "--rate",
            "--ip-listeners",
            "--mount-listeners",
            "--server-listeners",
        ]
        .iter()
        .find(|f| arg == **f)
        {
            let value: u64 = text(&mut args, field)?
                .parse()
                .map_err(|_| format!("{field}: expected a number"))?;
            match *field {
                "--rate" => query.rate = Some(value),
                "--ip-listeners" => query.ip_listeners = Some(value),
                "--mount-listeners" => query.mount_listeners = Some(value),
                _ => query.server_listeners = Some(value),
            }
        } else if arg == "--config" {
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
    if explain {
        query.ip = ip.ok_or("--explain requires --ip")?;
        let server = Server::from_path(&path)?;
        print!("{}", server.explain(&query)?);
        return Ok(());
    }
    if ip.is_some() || query.source || query.country.is_some() || query.asn.is_some() {
        return Err(
            "--ip, --ua, --mount, --country, --asn and --source only work with --explain".into(),
        );
    }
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

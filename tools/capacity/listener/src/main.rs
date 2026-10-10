//! External continuous readers; no changes to the measured server.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};

#[derive(Clone, Deserialize, Serialize)]
struct Control {
    target: usize,
    paths: Vec<String>,
    phase: String,
    #[serde(default)]
    slow: bool,
    #[serde(default)]
    hls_target: usize,
    #[serde(default = "yes")]
    primary: bool,
    #[serde(default = "yes")]
    backup: bool,
    #[serde(default)]
    hls_stop: bool,
}
fn yes() -> bool {
    true
}
#[derive(Default, Serialize)]
struct Counts {
    attempts: u64,
    failures: u64,
    unexpected_disconnects: u64,
    invalid_audio: u64,
    completed: u64,
    duration_seconds_sum: f64,
    latency_ms: Vec<f64>,
    errors: BTreeMap<String, u64>,
}
#[derive(Default)]
struct State {
    connected: AtomicU64,
    bytes: AtomicU64,
    counts: Mutex<Counts>,
}
fn error(state: &State, name: &str, connected: bool) {
    let mut c = state.counts.lock().unwrap();
    if connected {
        c.unexpected_disconnects += 1;
    } else {
        c.failures += 1;
    }
    *c.errors.entry(name.to_string()).or_default() += 1;
}
async fn reader(
    address: String,
    path: String,
    slow: bool,
    mut stop: watch::Receiver<bool>,
    state: Arc<State>,
    fixture: Option<Arc<Vec<u8>>>,
) {
    state.counts.lock().unwrap().attempts += 1;
    let started = Instant::now();
    let setup = async {
        let mut stream = TcpStream::connect(&address).await?;
        stream
            .write_all(
                format!(
                    "GET {path} HTTP/1.0\r\nHost: capacity\r\nUser-Agent: quikcast-capacity\r\n\r\n"
                )
                .as_bytes(),
            )
            .await?;
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(stream.read_u8().await?);
            if header.len() > 16384 {
                return Err(std::io::Error::other("header bound"));
            }
        }
        if !header.starts_with(b"HTTP/1.0 200 ") && !header.starts_with(b"HTTP/1.1 200 ") {
            return Err(std::io::Error::other(
                String::from_utf8_lossy(header.split(|b| *b == b'\r').next().unwrap_or(&[]))
                    .into_owned(),
            ));
        }
        Ok::<_, std::io::Error>(stream)
    };
    let stream = tokio::select! {
        _ = stop.changed() => return,
        r = tokio::time::timeout(Duration::from_secs(10), setup) => r,
    };
    let mut stream = match stream {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            error(&state, &e.to_string(), false);
            return;
        }
        Err(_) => {
            error(&state, "admission timeout", false);
            return;
        }
    };
    {
        let mut c = state.counts.lock().unwrap();
        if c.latency_ms.len() < 100000 {
            c.latency_ms.push(started.elapsed().as_secs_f64() * 1000.);
        }
    }
    state.connected.fetch_add(1, Ordering::Relaxed);
    let admitted = Instant::now();
    let mut buf = [0u8; 16384];
    let mut offset = None;
    loop {
        if slow {
            let _ = stop.changed().await;
            break;
        }
        let data = tokio::select! {
            _ = stop.changed() => break,
            r = tokio::time::timeout(Duration::from_secs(10),stream.read(&mut buf)) => r,
        };
        match data {
            Ok(Ok(n)) if n > 0 => {
                state.bytes.fetch_add(n as u64, Ordering::Relaxed);
                if let Some(tone) = &fixture {
                    let start = match offset {
                        Some(p) => Some(p),
                        None => (0..tone.len())
                            .find(|p| (0..n).all(|i| buf[i] == tone[(p + i) % tone.len()])),
                    };
                    if let Some(p) = start {
                        if !(0..n).all(|i| buf[i] == tone[(p + i) % tone.len()]) {
                            state.counts.lock().unwrap().invalid_audio += 1;
                            error(&state, "audio mismatch", true);
                            break;
                        }
                        offset = Some((p + n) % tone.len());
                    } else {
                        state.counts.lock().unwrap().invalid_audio += 1;
                        error(&state, "audio alignment", true);
                        break;
                    }
                }
            }
            Ok(Ok(_)) => {
                error(&state, "EOF", true);
                break;
            }
            Ok(Err(e)) => {
                error(&state, &e.to_string(), true);
                break;
            }
            Err(_) => {
                error(&state, "no audio for 10 seconds", true);
                break;
            }
        }
    }
    state.connected.fetch_sub(1, Ordering::Relaxed);
    let mut c = state.counts.lock().unwrap();
    c.completed += 1;
    c.duration_seconds_sum += admitted.elapsed().as_secs_f64();
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        return Err(
            "usage: capacity-listener ADDRESS CONTROL_JSON OUTPUT_JSONL [MP3_FIXTURE]".into(),
        );
    }
    let state = Arc::new(State::default());
    let fixture = args.get(4).map(std::fs::read).transpose()?.map(Arc::new);
    if fixture.as_ref().is_some_and(|f| f.is_empty()) {
        return Err("empty fixture".into());
    }
    let initial: Control = serde_json::from_slice(&std::fs::read(&args[2])?)?;
    let (updates, controls) = watch::channel(initial);
    let control_listener = TcpListener::bind("0.0.0.0:9010").await?;
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = control_listener.accept().await else {
                break;
            };
            let updates = updates.clone();
            tokio::spawn(async move {
                let job = async {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        head.push(socket.read_u8().await?);
                        if head.len() > 8192 {
                            return Err(std::io::Error::other("control header bound"));
                        }
                    }
                    let head = String::from_utf8_lossy(&head);
                    if !head
                        .to_ascii_lowercase()
                        .contains("x-capacity-control: disposable-capacity-control\r\n")
                    {
                        return Err(std::io::Error::other("control credential"));
                    }
                    if head.starts_with("POST / ") {
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|x| x.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if len > 65536 {
                            return Err(std::io::Error::other("control body bound"));
                        }
                        let mut body = vec![0; len];
                        socket.read_exact(&mut body).await?;
                        let control: Control =
                            serde_json::from_slice(&body).map_err(std::io::Error::other)?;
                        if control.target > 10000
                            || control.hls_target > 1000
                            || (control.target > 0 && control.paths.is_empty())
                        {
                            return Err(std::io::Error::other("control target bound"));
                        }
                        updates.send_replace(control);
                    } else if !head.starts_with("GET / ") {
                        return Err(std::io::Error::other("control method"));
                    }
                    let body =
                        serde_json::to_vec(&*updates.borrow()).map_err(std::io::Error::other)?;
                    socket.write_all(format!("HTTP/1.0 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n",body.len()).as_bytes()).await?;
                    socket.write_all(&body).await?;
                    Ok::<_, std::io::Error>(())
                };
                let _ = tokio::time::timeout(Duration::from_secs(2), job).await;
            });
        }
    });
    let mut clients: BTreeMap<u64, (watch::Sender<bool>, tokio::task::JoinHandle<()>)> =
        BTreeMap::new();
    let mut sequence = 0u64;
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut output = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&args[3])?;
    let mut last = Instant::now();
    let start = Instant::now();
    let mut max_lag: f64 = 0.;
    let mut expected = Instant::now();
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! { _=terminate.recv()=>break, _=tokio::signal::ctrl_c()=>break, _=tick.tick()=>{} }

        max_lag = max_lag.max(
            Instant::now()
                .saturating_duration_since(expected)
                .as_secs_f64(),
        );
        expected = Instant::now() + Duration::from_millis(200);
        let control = controls.borrow().clone();
        if control.target > 10000 || (control.target > 0 && control.paths.is_empty()) {
            return Err("invalid target".into());
        }
        while clients.len() > control.target {
            let (_, (stop, task)) = clients.pop_last().unwrap();
            let _ = stop.send(true);
            let _ = task.await;
        }
        // The host controller applies an explicit connection-rate budget in 1s steps.
        while clients.len() < control.target {
            let (stop, rx) = watch::channel(false);
            let path = control.paths[sequence as usize % control.paths.len()].clone();
            let task = tokio::spawn(reader(
                args[1].clone(),
                path,
                control.slow,
                rx,
                state.clone(),
                fixture.clone(),
            ));
            clients.insert(sequence, (stop, task));
            sequence += 1;
        }
        if last.elapsed() >= Duration::from_secs(1) {
            use std::io::Write;
            let c = state.counts.lock().unwrap();
            let mut lat = c.latency_ms.clone();
            lat.sort_by(f64::total_cmp);
            let quantile = |q: f64| {
                lat.get(((lat.len().saturating_sub(1)) as f64 * q) as usize)
                    .copied()
            };
            writeln!(
                output,
                "{}",
                serde_json::json!({"unix_seconds":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs_f64(),"elapsed_seconds":start.elapsed().as_secs_f64(),"phase":control.phase,"requested":control.target,"connected":state.connected.load(Ordering::Relaxed),"bytes":state.bytes.load(Ordering::Relaxed),"attempts":c.attempts,"failures":c.failures,"unexpected_disconnects":c.unexpected_disconnects,"invalid_audio":c.invalid_audio,"completed":c.completed,"duration_seconds_sum":c.duration_seconds_sum,"latency_samples":lat.len(),"admission_ms_p50":quantile(0.5),"admission_ms_p95":quantile(0.95),"admission_ms_p99":quantile(0.99),"scheduler_lag_max_seconds":max_lag,"errors":c.errors})
            )?;
            output.flush()?;
            last = Instant::now();
            max_lag = 0.;
        }
    }
    for (_, (stop, task)) in clients {
        let _ = stop.send(true);
        let _ = task.await;
    }
    Ok(())
}

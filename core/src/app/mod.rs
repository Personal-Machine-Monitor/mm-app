pub mod name;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info};

use crate::api::{self, Api};
use crate::collect::{Batch, Collector, Sample, Scheduler, now_ms};
use crate::collectors;
use crate::config::{Config, Paths};
use crate::discovery;
use crate::hub::Hub;
use crate::pairing::spake::Window;
use crate::pairing::{Identity, Peers};
use crate::transport::leases::Leases;
use crate::transport::publisher::Publisher;
use crate::transport::receiver::Receiver;

/// Runs the node until `cancel` fires or the process gets Ctrl-C/SIGTERM. A role change restarts
/// the app inside this process with the new config (ADR 0007).
pub fn run_blocking(paths: &Paths, cancel: CancellationToken) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(async {
        tokio::spawn(cancel_on_signal(cancel.clone()));
        let sessions = api::Sessions::default();
        let remote_sessions = api::remote::RemoteSessions::default();
        // held across in-process restarts, so no other program can take the port in between
        // and be sent requests meant for mm-core
        let mut local: Option<(u16, std::net::TcpListener)> = None;
        // what's wrong with config.toml while the settings before it are kept (Settings shows it)
        let problem = ConfigProblem::default();
        let mut last: Option<Config> = None;
        loop {
            // read before loading: an edit in between is then seen by the watcher, not missed
            let text = std::fs::read(&paths.config_file).ok();
            let cfg = match (Config::load(&paths.config_file), last.take()) {
                (Ok(cfg), _) => {
                    *problem.lock().unwrap() = None;
                    cfg
                }
                // the file broke between the watcher's check and this reload: keep running
                (Err(e), Some(prev)) => {
                    error!("{e:#}; keeping the settings from before");
                    *problem.lock().unwrap() = Some(format!("{e:#}"));
                    prev
                }
                (Err(e), None) => return Err(e),
            };
            last = Some(cfg.clone());
            let listener = match &local {
                Some((port, l)) if *port == cfg.api_port => l.try_clone()?,
                _ => {
                    drop(local.take()); // a changed port: let the old one go first
                    let l = api::listen(cfg.api_port)?;
                    let clone = l.try_clone()?;
                    local = Some((cfg.api_port, l));
                    clone
                }
            };
            match run(
                paths,
                cfg,
                &cancel,
                sessions.clone(),
                remote_sessions.clone(),
                listener,
                Watched {
                    text,
                    problem: problem.clone(),
                },
            )
            .await?
            {
                Exit::Restart => info!("restarting with the new configuration"),
                Exit::Stop => return Ok(()),
            }
        }
    });
    // A collector that ignores its deadline keeps a blocking thread busy; don't wait for it.
    rt.shutdown_timeout(Duration::from_secs(1));
    result
}

enum Exit {
    Stop,
    Restart,
}

/// What's wrong with config.toml, while mm-core keeps the settings it had before the edit.
pub type ConfigProblem = Arc<std::sync::Mutex<Option<String>>>;

/// config.toml as this run read it, for the watcher.
struct Watched {
    text: Option<Vec<u8>>,
    problem: ConfigProblem,
}

/// How often config.toml is checked for hand edits, and how long an edit must stay unchanged
/// before it's used (an editor may write a file in steps: empty first, then the text).
const CONFIG_CHECK: Duration = Duration::from_secs(3);
const CONFIG_SETTLE: Duration = Duration::from_secs(1);

/// Restarts mm-core in-process when config.toml is edited by hand and still reads correctly. A
/// file with a mistake is reported (Settings shows it) and the running settings are kept: today's
/// file is the one mm-core starts with next time, so a mistake is better found now.
async fn watch_config(
    path: std::path::PathBuf,
    watched: Watched,
    restart: Arc<Notify>,
    cancel: CancellationToken,
) {
    let Watched {
        text: running,
        problem,
    } = watched;
    let mut seen = running.clone();
    let mut tick = tokio::time::interval(CONFIG_CHECK);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tick.tick() => {}
        }
        let now = std::fs::read(&path).ok();
        if now == seen {
            continue;
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(CONFIG_SETTLE) => {}
        }
        let settled = std::fs::read(&path).ok();
        if settled != now {
            continue; // still being written: look again next time
        }
        seen = now;
        if seen == running {
            *problem.lock().unwrap() = None; // put back as it was
            continue;
        }
        match Config::load(&path) {
            Ok(_) => {
                info!("{} changed; restarting with it", path.display());
                restart.notify_one();
                return;
            }
            Err(e) => {
                tracing::warn!("{e:#}; keeping the current settings until it's fixed");
                *problem.lock().unwrap() = Some(format!("{e:#}"));
            }
        }
    }
}

async fn run(
    paths: &Paths,
    cfg: Config,
    outer: &CancellationToken,
    sessions: api::Sessions,
    remote_sessions: api::remote::RemoteSessions,
    listener: std::net::TcpListener,
    watched: Watched,
) -> Result<Exit> {
    let cancel = outer.child_token();
    let me = Arc::new(Identity::load_or_create(&paths.data_dir)?);
    let peers = Peers::load(&paths.data_dir)?;
    let token = api::load_or_create_token(&paths.data_dir)?;
    let mut collectors = collectors::enabled(&cfg);
    // your own scripts (docs/collectors.md); their startup runs block, so off the async threads
    let exec_status = collectors::exec::Statuses::default();
    if !cfg.exec.is_empty() {
        let (list, dir, st) = (
            cfg.exec.clone(),
            paths.data_dir.clone(),
            exec_status.clone(),
        );
        collectors.extend(
            tokio::task::spawn_blocking(move || collectors::exec::start(&list, &dir, &st)).await?,
        );
    }
    let descs: Vec<_> = collectors.iter().flat_map(|c| c.describe()).collect();
    let mut info = collectors::machine_info();
    info.role = cfg.role.as_str().into();
    let name = cfg.name.clone().unwrap_or_else(|| info.hostname.clone());
    info.name = name.clone(); // sent on every connection, so a rename reaches the hosts
    info.config_path = paths.config_file.display().to_string();
    info!(role = cfg.role.as_str(), node = %me.id.short(), %name, version = env!("MM_VERSION"), "starting");

    let mut tasks = JoinSet::new();
    let (leases, live) = Leases::new();
    tasks.spawn(leases.clone().run(cancel.clone()));
    let window = Arc::new(Window::default());
    // events from programs on this machine (ADR 0009), sent on to every host
    let events = crate::events::Events::new();
    tasks.spawn(events.clone().run(cancel.clone()));
    if cfg.os_events {
        let processes = cfg.os_event_processes.clone();
        tasks.spawn(crate::events::os::follow(
            events.clone(),
            processes,
            cancel.clone(),
        ));
    }
    if cfg.syslog {
        tasks.spawn(crate::events::syslog::listen(
            events.clone(),
            cfg.syslog_port,
            cancel.clone(),
        ));
    }

    // a host is also an agent of itself: its own batches go straight into the hub
    let hub = cfg.role.hosts().then(|| {
        Hub::new(
            me.id,
            name.clone(),
            leases.clone(),
            info.clone(),
            descs.clone(),
        )
    });
    // hosts keep history (ADR 0016)
    let store = hub
        .is_some()
        .then(|| crate::store::Store::new(&paths.data_dir, cfg.history_days));
    // hosts check alert rules against what their agents report
    let alerts = hub.is_some().then(|| {
        Arc::new(std::sync::Mutex::new(crate::alerts::Alerts::new(
            cfg.alerts.clone(),
            crate::collect::now_ms(),
        )))
    });
    if let (Some(hub), Some(store), Some(alerts)) = (&hub, &store, &alerts) {
        let (hub, store, alerts, stop) =
            (hub.clone(), store.clone(), alerts.clone(), cancel.clone());
        tasks.spawn(async move {
            let mut tick = tokio::time::interval(crate::alerts::CHECK_EVERY);
            loop {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tick.tick() => {}
                }
                let views = hub.alert_views();
                let found = alerts
                    .lock()
                    .unwrap()
                    .check(crate::collect::now_ms(), &views);
                for (id, event) in found {
                    info!(machine = %id.short(), title = %event.title, "alert");
                    if let Err(e) = store.add_events(&id, &[event]) {
                        tracing::warn!("can't store an alert: {e:#}");
                    }
                }
            }
        });
    }
    if let (Some(hub), Some(store)) = (&hub, &store) {
        tasks.spawn(hub.clone().run(cancel.clone()));
        tasks.spawn(store.clone().run(hub.clone(), cancel.clone()));
        // a host stores its own events as they come
        let (own, to, id, stop) = (events.clone(), store.clone(), me.id, cancel.clone());
        tasks.spawn(async move {
            own.follow(stop, |list| {
                if let Err(e) = to.add_events(&id, &list) {
                    tracing::warn!("can't store events: {e:#}");
                }
            })
            .await
        });
        let receiver = Arc::new(Receiver {
            me: me.clone(),
            name: name.clone(),
            peers: peers.clone(),
            window: window.clone(),
            hub: hub.clone(),
            store: store.clone(),
            alerts: alerts.clone().expect("hosts check alerts"),
        });
        let (_, serve) = receiver
            .bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, cfg.port)))
            .await?;
        tasks.spawn(until(cancel.clone(), serve));
    }
    let publisher = cfg.role.reports().then(|| {
        Publisher::new(
            me.clone(),
            peers.clone(),
            leases.clone(),
            info.clone(),
            descs.clone(),
            events.clone(),
        )
    });
    if let Some(p) = &publisher {
        tasks.spawn(p.clone().run(cancel.clone()));
    }

    // discovery is a convenience: without it, pairing by address still works
    let mdns = (cfg.discovery && (hub.is_some() || publisher.is_some()))
        .then(discovery::daemon)
        .flatten();
    if let Some(daemon) = &mdns {
        if hub.is_some()
            && let Err(e) = discovery::advertise(daemon, &me.id, &name, cfg.port)
        {
            tracing::warn!("can't advertise on the LAN: {e:#}");
        }
        if let Some(p) = &publisher {
            tasks.spawn(discovery::browse(
                daemon.clone(),
                me.id,
                p.clone(),
                cancel.clone(),
            ));
        }
    }

    // remote access needs a password; a bad certificate or busy port is logged, not fatal
    let remote_password = api::remote::read_password_hash(&paths.data_dir);
    let remote_cert = (cfg.remote && remote_password.is_some())
        .then(|| {
            let host = collectors::machine_info().hostname;
            let addresses = api::remote::lan_addresses();
            api::remote::RemoteCert::load_or_create(&paths.data_dir, &host, &addresses)
                .inspect_err(|e| tracing::error!("remote access off: {e:#}"))
                .ok()
        })
        .flatten();
    let restart = Arc::new(Notify::new());
    let api = Arc::new(Api {
        me,
        name,
        role: cfg.role,
        port: cfg.api_port,
        agent_port: cfg.port,
        config_file: paths.config_file.clone(),
        token,
        peers,
        window,
        hub: hub.clone(),
        publisher: publisher.clone(),
        store,
        restart: restart.clone(),
        sessions,
        links: Default::default(),
        dashboard: cfg.dashboard.into(),
        remote_sessions,
        failures: Default::default(),
        remote_password,
        remote: api::RemoteState {
            enabled: cfg.remote,
            port: cfg.remote_port,
            fingerprint: remote_cert.as_ref().map(|c| c.fingerprint()),
        },
        data_dir: paths.data_dir.clone(),
        events,
        alerts,
        os_events: cfg.os_events,
        os_event_processes: cfg.os_event_processes.clone(),
        ignore_disks: cfg.ignore_disks.clone(),
        syslog: cfg.syslog,
        syslog_port: cfg.syslog_port,
        exec: exec_status.clone(),
        config_problem: watched.problem.clone(),
        seen: Default::default(),
    });
    tasks.spawn(watch_config(
        paths.config_file.clone(),
        watched,
        restart.clone(),
        cancel.clone(),
    ));
    tasks.spawn(until(cancel.clone(), api.clone().serve(listener)?));
    if let Some(cert) = &remote_cert {
        match api::remote::bind(api.clone(), cfg.remote_port, cert).await {
            Ok(serve) => drop(tasks.spawn(until(cancel.clone(), serve))),
            Err(e) => tracing::error!("remote access off: {e:#}"),
        }
    }

    let sink = move |batch: Batch| {
        if let Some(p) = &publisher {
            p.publish(&batch);
        }
        if let Some(h) = &hub {
            h.ingest_own(&batch);
        }
        debug!(samples = batch.samples.len(), "cycle");
    };
    let scheduler = Scheduler::new(collectors, &cfg, live).run(cancel.clone(), sink);
    tokio::pin!(scheduler);
    let exit = loop {
        tokio::select! {
            _ = &mut scheduler => break Ok(Exit::Stop),
            _ = restart.notified() => break Ok(Exit::Restart),
            // a task that panicked is gone for good (the publisher: this machine stops
            // reporting), so stop with an error and let the service manager start afresh
            Some(joined) = tasks.join_next() => if let Err(e) = joined {
                error!("a background task failed: {e}");
                break Err(anyhow::anyhow!("a background task failed: {e}"));
            },
        }
    };
    cancel.cancel();
    while let Some(joined) = tasks.join_next().await {
        if let Err(e) = joined {
            error!("a background task failed while stopping: {e}");
        }
    }
    if let Some(daemon) = mdns {
        let _ = daemon.shutdown(); // says goodbye on the LAN, so agents drop this host quickly
    }
    info!("stopped");
    exit
}

/// Runs `fut` until it ends or `cancel` fires, whichever is first.
async fn until(cancel: CancellationToken, fut: impl Future<Output = ()>) {
    tokio::select! {
        _ = cancel.cancelled() => {}
        _ = fut => {}
    }
}

async fn cancel_on_signal(cancel: CancellationToken) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            },
            Err(_) => drop(tokio::signal::ctrl_c().await),
        }
    }
    #[cfg(not(unix))]
    drop(tokio::signal::ctrl_c().await);
    cancel.cancel();
}

/// `mm-core dump`: one collection cycle plus the descriptors, as JSON on stdout.
pub fn dump(paths: &Paths) -> Result<()> {
    let cfg = Config::load(&paths.config_file)?;
    let mut collectors = collectors::enabled(&cfg);
    let status = collectors::exec::Statuses::default();
    collectors.extend(collectors::exec::start(&cfg.exec, &paths.data_dir, &status));
    for s in status
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.state == "blocked")
    {
        eprintln!(
            "script {} not run: {}",
            s.name,
            s.error.as_deref().unwrap_or("")
        );
    }
    std::thread::sleep(Duration::from_secs(1)); // scripts' first runs, on their own threads
    collect_all(&mut collectors); // primes values measured between runs, such as CPU usage
    std::thread::sleep(Duration::from_secs(1));
    let samples = collect_all(&mut collectors);
    let metrics: Vec<_> = collectors.iter().flat_map(|c| c.describe()).collect();
    let out =
        serde_json::json!({ "metrics": metrics, "batch": Batch { ts_ms: now_ms(), samples } });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

fn collect_all(collectors: &mut [Box<dyn Collector>]) -> Vec<Sample> {
    let mut samples = Vec::new();
    for c in collectors {
        if let Err(e) = c.collect(&mut |s| samples.push(s)) {
            tracing::warn!(collector = c.name(), "collection failed: {e:#}");
        }
    }
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn hand_edits_restart_only_when_the_file_reads() {
        let dir = std::env::temp_dir().join(format!("mm-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let good = b"role = \"agent\"\n".to_vec();
        std::fs::write(&path, &good).unwrap();
        let (restart, problem, cancel) = (
            Arc::new(Notify::new()),
            ConfigProblem::default(),
            CancellationToken::new(),
        );
        let watched = Watched {
            text: Some(good.clone()),
            problem: problem.clone(),
        };
        let task = tokio::spawn(watch_config(
            path.clone(),
            watched,
            restart.clone(),
            cancel.clone(),
        ));
        let wait = || tokio::time::sleep(CONFIG_CHECK + CONFIG_SETTLE + Duration::from_secs(1));

        // a mistake: reported, no restart
        std::fs::write(&path, "role = \"nonsense\"\n").unwrap();
        wait().await;
        assert!(problem.lock().unwrap().is_some());
        assert!(!task.is_finished());

        // put back as it was: nothing to report, still no restart
        std::fs::write(&path, &good).unwrap();
        wait().await;
        assert!(problem.lock().unwrap().is_none());
        assert!(!task.is_finished());

        // a good edit: restart
        std::fs::write(&path, "role = \"agent\"\nsyslog = true\n").unwrap();
        tokio::time::timeout(Duration::from_secs(10), restart.notified())
            .await
            .expect("restarts after a good edit");
        task.await.unwrap();
        cancel.cancel();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

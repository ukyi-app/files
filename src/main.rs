use files::config::Config;
use files::http;
use files::store::reconcile;
use std::future::IntoFuture;
use std::time::Duration;

fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = fmt().with_env_filter(filter).json().try_init();
}

/// 종료 신호(SIGTERM·SIGINT)를 **지금** 등록하고, 신호가 오면 닫히는 채널을 돌려준다.
///
/// 컨테이너에서 이 앱은 PID 1이다 — 커널은 PID 1에 SIGTERM의 기본 동작(종료)을 적용하지 않으므로
/// 직접 받지 않으면 SIGTERM은 무시되고 grace 뒤 SIGKILL로 끝난다(진행 중 요청이 끊긴다).
/// 등록을 리스너 바인드 **전에** 하는 이유: 처리기가 없는 순간에 온 SIGTERM은 PID 1이 아닌 곳에서
/// 프로세스를 곧바로 죽인다.
fn install_shutdown() -> std::io::Result<tokio::sync::watch::Receiver<()>> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let (tx, rx) = tokio::sync::watch::channel(());
    tokio::spawn(async move {
        let name = tokio::select! {
            _ = term.recv() => "SIGTERM",
            _ = int.recv() => "SIGINT",
        };
        tracing::info!(signal = name, "shutdown signal received");
        drop(tx); // 송신자를 닫는다 = 모든 수신자의 `changed()`가 깨어난다
    });
    Ok(rx)
}

async fn shutdown_signal(mut rx: tokio::sync::watch::Receiver<()>) {
    let _ = rx.changed().await;
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let shutdown = install_shutdown()?;

    let cfg = Config::from_env(|k| std::env::var(k).ok()).map_err(|e| anyhow::anyhow!(e))?;
    // 기동 불변식: upload_timeout < gc_grace
    cfg.validate().map_err(|e| anyhow::anyhow!(e))?;

    let internal_port = cfg.internal_port;
    let public_port = cfg.public_port;
    let gc_grace = Duration::from_secs(cfg.gc_grace_secs);
    let reconcile_interval = Duration::from_secs(cfg.gc_grace_secs);
    // GC 무덤 정산 대기의 **유일한 상계**. `upload_timeout`에서 파생한다(새 env 노브 없음).
    // cfg가 build_state로 move되기 **전에** 뽑는다(gc_grace와 동형). 기본값: 600s + 60s = 660s.
    let settle_timeout = reconcile::settle_timeout_from(Duration::from_secs(cfg.upload_timeout_secs));

    let state = http::build_state(cfg)?; // ← 여기서 cfg가 move된다(그리고 .objects를 만든다)

    // 부팅 시 reconciliation 1회. ⚠ **put과 같은 Store**를 넘긴다(D-1/D-3) — 핀 등록부는
    // in-process이고, 같은 root로 Store를 새로 만들면 등록부가 갈라져 버그가 부활한다.
    if let Err(e) = reconcile::run_once(&state.store, gc_grace, settle_timeout).await {
        tracing::warn!(error = %e, "boot reconciliation failed");
    }

    // 주기 reconciliation(저속 스크럽 포함). grace-period GC라 진행 중 업로드와 안전 공존.
    {
        let s = state.store.clone(); // 같은 Arc 등록부를 공유(Store::clone)
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(reconcile_interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick.tick().await; // 즉시 발생하는 첫 tick은 boot에서 이미 수행
            loop {
                tick.tick().await;
                match reconcile::run_once(&s, gc_grace, settle_timeout).await {
                    Ok(stats) => tracing::info!(?stats, "reconcile"),
                    Err(e) => tracing::warn!(error = %e, "reconcile failed"),
                }
            }
        });
    }

    let internal = http::internal::router(state.clone());
    let public = http::public::router(state);

    let il = tokio::net::TcpListener::bind(("0.0.0.0", internal_port)).await?;
    let pl = tokio::net::TcpListener::bind(("0.0.0.0", public_port)).await?;
    tracing::info!(internal_port, public_port, "files listening");

    let internal_srv =
        axum::serve(il, internal).with_graceful_shutdown(shutdown_signal(shutdown.clone()));
    let public_srv = axum::serve(pl, public).with_graceful_shutdown(shutdown_signal(shutdown));

    let (ri, rp) = tokio::join!(internal_srv.into_future(), public_srv.into_future());
    ri?;
    rp?;
    Ok(())
}

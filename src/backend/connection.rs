use crate::app::{AppCore, UiEvent};
use crate::models::NetworkStatus;
use fischl::utils::check_network_status;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub async fn check_network_connectivity(app: &AppCore) -> NetworkStatus {
    let endpoints = [
        "https://github.com",
        "https://connectivitycheck.gstatic.com/generate_204",
    ];
    let mut best_latency: Option<u64> = None;
    let mut any_ok = false;

    for url in endpoints {
        let started = Instant::now();
        if let Ok(resp) = check_network_status(url.to_string()).await {
            if resp.status().is_success() || resp.status().is_redirection() {
                let ms = started.elapsed().as_millis() as u64;
                best_latency = Some(best_latency.map_or(ms, |b| b.min(ms)));
                any_ok = true;
                break;
            }
        }
    }

    let status = if !any_ok {
        NetworkStatus {
            status: "offline".to_string(),
            latency_ms: None,
            message: "No network connection detected".to_string(),
        }
    } else if best_latency.unwrap_or(0) > 2500 {
        NetworkStatus {
            status: "slow".to_string(),
            latency_ms: best_latency,
            message: format!("High latency ({} ms)", best_latency.unwrap_or(0)),
        }
    } else {
        NetworkStatus {
            status: "online".to_string(),
            latency_ms: best_latency,
            message: String::new(),
        }
    };

    if let Ok(mut guard) = app.network_status.write() {
        *guard = status.clone();
    }
    status
}

pub fn start_connection_monitor(app: Arc<AppCore>) {
    let app_clone = Arc::clone(&app);
    app.rt.spawn(async move {
        let mut last_status = String::new();
        loop {
            let st = check_network_connectivity(&app_clone).await;
            if st.status != last_status {
                last_status = st.status.clone();
                app_clone.emit(UiEvent::ConnectionStatus(st.status.clone()));
            }
            if st.status == "offline" {
                let q = app_clone.downloads.queue.lock().unwrap().clone();
                if let Some(queue) = q {
                    queue.auto_pause();
                }
            } else {
                let q = app_clone.downloads.queue.lock().unwrap().clone();
                if let Some(queue) = q {
                    if queue.is_auto_paused() {
                        queue.auto_resume();
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
}

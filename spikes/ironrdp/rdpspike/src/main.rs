//! macOS CLI driver. Reads HALO_RDP_* from the environment (never prints them).
//! Usage: rdpspike-cli [seconds] [snapshot.ppm]   (RDPSPIKE_CODECS=remotefx:off,... optional)

use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Cli {
    last: Mutex<Option<(Vec<u8>, u16, u16)>>,
    freeze: Mutex<Option<std::time::Instant>>,
}

impl rdpspike::Sink for Cli {
    fn log(&self, line: &str) {
        println!("{line}");
    }
    fn frame(&self, rgba: &[u8], w: u16, h: u16) {
        if self.freeze.lock().unwrap().is_some_and(|t| std::time::Instant::now() > t) { return; }
        *self.last.lock().unwrap() = Some((rgba.to_vec(), w, h));
    }
}

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(15);
    let snapshot = args.get(2).cloned();
    let scenario = env("RDPSPIKE_SCENARIO");
    let domain = env("HALO_RDP_DOMAIN");
    let settings = rdpspike::Settings {
        host: env("HALO_RDP_HOST"),
        port: env("HALO_RDP_PORT").parse().unwrap_or(3389),
        user: env("HALO_RDP_USER"),
        domain: (!domain.is_empty()).then_some(domain),
        password: env("HALO_RDP_PASSWORD"),
        width: 1920,
        height: 1080,
        codecs: env("RDPSPIKE_CODECS").split(',').filter(|c| !c.is_empty()).map(str::to_owned).collect(),
    };
    anyhow::ensure!(!settings.host.is_empty() && !settings.user.is_empty(), "HALO_RDP_HOST/USER not set");

    let freeze = std::time::Instant::now() + Duration::from_secs(secs.saturating_sub(5));
    let cli = Arc::new(Cli { last: Mutex::new(None), freeze: Mutex::new(Some(freeze)) });
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let sink: Arc<dyn rdpspike::Sink> = cli.clone();
    let stx = tx.clone();
    let ssink = sink.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(secs));
        let _ = tx.send(rdpspike::Input::Close);
        std::thread::sleep(Duration::from_secs(3));
        let _ = tx.send(rdpspike::Input::Close);
    });
    rt.spawn(rdpspike::scenario(scenario, secs, stx, ssink));
    let res = rt.block_on(rt_timeout(rdpspike::run(settings, sink, rx), secs + 5));
    if let (Some(path), Some((rgba, w, h))) = (snapshot, cli.last.lock().unwrap().take()) {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in rgba.chunks_exact(4) {
            out.extend_from_slice(&px[..3]);
        }
        std::fs::write(&path, out)?;
        println!("snapshot written to {path}");
    }
    res
}

async fn rt_timeout(f: impl std::future::Future<Output = anyhow::Result<()>>, secs: u64) -> anyhow::Result<()> {
    match tokio::time::timeout(Duration::from_secs(secs), f).await {
        Ok(r) => r,
        Err(_) => Ok(()),
    }
}

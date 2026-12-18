//! Live system readings for the HUD: CPU, memory, GPU, disk. Sampled on a background thread.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Stats {
    pub cpu: f32,
    pub cpu_hist: Vec<f32>,
    pub ram_used: f64,
    pub ram_total: f64,
    pub gpu: Option<f32>,
    pub gpu_name: String,
    pub vram_used: f64,
    pub vram_total: f64,
    pub disk_free: f32,
    pub battery: Option<f32>,
}

pub type Shared = Arc<Mutex<Stats>>;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn nvidia() -> Option<(f32, String, f64, f64)> {
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args(["--query-gpu=utilization.gpu,name,memory.used,memory.total", "--format=csv,noheader,nounits"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    let line = String::from_utf8_lossy(&out.stdout).lines().next()?.to_string();
    let f: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
    if f.len() < 4 {
        return None;
    }
    Some((f[0].parse().ok()?, f[1].to_string(), f[2].parse::<f64>().ok()? / 1024.0, f[3].parse::<f64>().ok()? / 1024.0))
}

#[cfg(windows)]
fn battery() -> Option<f32> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent == 255 {
        None
    } else {
        Some(s.BatteryLifePercent as f32)
    }
}

#[cfg(not(windows))]
fn battery() -> Option<f32> {
    None
}

pub fn start() -> Shared {
    let shared: Shared = Arc::new(Mutex::new(Stats::default()));
    let out = shared.clone();
    std::thread::Builder::new()
        .name("stats".into())
        .spawn(move || {
            let mut sys = sysinfo::System::new();
            let mut disks = sysinfo::Disks::new_with_refreshed_list();
            let mut last_gpu = Instant::now() - Duration::from_secs(10);
            let mut has_nvidia = true;
            loop {
                sys.refresh_cpu_usage();
                sys.refresh_memory();
                let cpu = sys.global_cpu_usage();
                let mut gpu = None;
                if has_nvidia && last_gpu.elapsed() > Duration::from_secs(3) {
                    last_gpu = Instant::now();
                    gpu = nvidia();
                    if gpu.is_none() {
                        has_nvidia = false;
                    }
                }
                disks.refresh(true);
                let (free, total) = disks.list().iter().fold((0u64, 0u64), |a, d| (a.0 + d.available_space(), a.1 + d.total_space()));
                {
                    let mut s = shared.lock().unwrap();
                    s.cpu = cpu;
                    s.cpu_hist.push(cpu);
                    if s.cpu_hist.len() > 40 {
                        s.cpu_hist.remove(0);
                    }
                    s.ram_used = sys.used_memory() as f64 / 1_073_741_824.0;
                    s.ram_total = sys.total_memory() as f64 / 1_073_741_824.0;
                    if let Some((u, name, vu, vt)) = gpu {
                        s.gpu = Some(u);
                        s.gpu_name = name.replace("NVIDIA ", "").replace("GeForce ", "");
                        s.vram_used = vu;
                        s.vram_total = vt;
                    }
                    s.disk_free = if total > 0 { free as f32 / total as f32 * 100.0 } else { 0.0 };
                    s.battery = battery();
                }
                std::thread::sleep(Duration::from_millis(1500));
            }
        })
        .ok();
    out
}

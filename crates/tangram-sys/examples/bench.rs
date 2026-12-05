//! Manual measurement: process-list duration and CPU use of the idle sampler.
#![allow(clippy::unwrap_used)]
use std::sync::Arc;
use std::time::{Duration, Instant};
use tangram_sys::*;

#[cfg(windows)]
fn cpu_secs() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let z = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    // SAFETY: valid out pointers for the current process.
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    let t = |f: FILETIME| (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) as f64 / 1e7;
    t(k) + t(u)
}

#[cfg(not(windows))]
fn cpu_secs() -> f64 {
    0.0
}

fn main() {
    let sys = Arc::new(LocalSystem::new());
    let t = Instant::now();
    let l = sys.processes().unwrap();
    println!("first processes(): {} procs, {:?}", l.len(), t.elapsed());
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(1000));
        let t = Instant::now();
        let l = sys.processes().unwrap();
        println!("processes(): {} procs, {:?}", l.len(), t.elapsed());
    }
    let s = Sampler::new(sys.clone(), SamplerConfig::default());
    let sub = s.subscribe().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let c0 = cpu_secs();
    let w0 = Instant::now();
    std::thread::sleep(Duration::from_secs(20));
    let c1 = cpu_secs();
    let w = w0.elapsed().as_secs_f64();
    println!(
        "sampler CPU over {w:.1}s: {:.3}s => {:.2}% of one core, history {}",
        c1 - c0,
        (c1 - c0) / w * 100.0,
        sub.history().len()
    );
    drop(sub);
}

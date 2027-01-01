#![windows_subsystem = "windows"]
mod audio;
mod banner;
mod cpu;
mod dsp;
mod edits;
mod fillers;
mod gesture;
mod gpu;
mod model;
mod overlay;
mod state;
mod tick;
mod tray;
mod verify;
use anyhow::{Result, ensure};
use state::*;
use std::{
    env,
    path::{Path, PathBuf},
    sync::mpsc::channel,
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::Debug::SetErrorMode, LibraryLoader::SetDllDirectoryW, Threading::*},
    UI::HiDpi::*,
};
fn runtime() -> Result<ort::environment::Environment> {
    Ok(ort::init_from(env::current_dir()?.join("runtime").join("onnxruntime.dll"))?.build()?)
}
fn dirs(p: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| d.file_name().to_string_lossy().starts_with(prefix))
        .map(|d| d.path())
        .collect();
    v.sort_by_key(|p| {
        p.file_name()
            .unwrap()
            .to_string_lossy()
            .trim_start_matches('v')
            .split('.')
            .filter_map(|s| s.parse::<i32>().ok())
            .collect::<Vec<_>>()
    });
    v.reverse();
    v
}
fn dlls() -> Result<()> {
    let private = env::current_dir()?.join("runtime");
    ensure!(
        private.join("cudart64_12.dll").is_file(),
        "Private CUDA runtime missing"
    );
    let mut paths = vec![private.clone()];
    if let Some(bin) = env::var_os("CUDNN_BIN") {
        paths.push(bin.into())
    }
    let pf = PathBuf::from(env::var_os("ProgramFiles").unwrap_or("C:\\Program Files".into()));
    for d in dirs(&pf.join("NVIDIA/CUDNN"), "v9") {
        paths.extend(dirs(&d.join("bin"), "12"))
    }
    if let Some(p) = env::var_os("CUDA_PATH") {
        paths.push(PathBuf::from(p).join("bin"))
    }
    paths.extend(
        dirs(&pf.join("NVIDIA GPU Computing Toolkit/CUDA"), "v12")
            .into_iter()
            .map(|d| d.join("bin")),
    );
    paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    // Initialize process-wide loader settings before starting any worker threads.
    unsafe {
        env::set_var("PATH", env::join_paths(paths)?);
        ensure!(SetDllDirectoryW(wide(&private.to_string_lossy()).as_ptr()) != 0);
    }
    Ok(())
}
fn run() -> Result<()> {
    unsafe {
        SetErrorMode(0x8003);
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let test = env::args().any(|s| s == "--self-test");
    if !test && !env::args().any(|s| s == "--preview") {
        env::set_current_dir(env::current_exe()?.parent().unwrap())?
    }
    std::panic::set_hook(Box::new(|info| {
        log(format!("Internal failure at {:?}", info.location()));
        std::process::exit(2)
    }));
    if env::args().any(|s| s == "--preview") {
        return overlay::preview();
    }
    dlls()?;
    if env::args().any(|s| s == "--gpu-worker") {
        return gpu::serve();
    }
    if test {
        verify::native_test()?;
        overlay::test()?;
        audio::test()?;
        log("Self-test passed");
        return Ok(());
    }
    unsafe {
        let single = CreateMutexW(
            std::ptr::null(),
            0,
            wide(r"Local\KnobTalk-BNR1-PTT").as_ptr(),
        );
        ensure!(!single.is_null());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        let event = CreateEventW(
            std::ptr::null(),
            1,
            0,
            wide(r"Local\KnobTalk-Quit").as_ptr(),
        );
        ensure!(!event.is_null());
        log(format!(
            "Starting KnobTalk native, PID {}",
            std::process::id()
        ));
        let app = App::new();
        let (tx, rx) = channel();
        let a = app.clone();
        let b = app.clone();
        let g = thread::spawn(move || gesture::poll(a, tx));
        let w = thread::spawn(move || {
            if let Err(e) = audio::run(b.clone(), rx) {
                log(format!("Startup failed {e}"));
                b.set("Startup failed");
                b.notify("Startup failed", "Check status.log and the model files.");
            }
        });
        let c = app.clone();
        let ui = thread::spawn(move || {
            if let Err(e) = overlay::run(c) {
                log(format!("Vortex failed {e}"))
            }
        });
        tray::run(&app, event)?;
        app.shutdown();
        let _ = ui.join();
        let _ = g.join();
        let _ = w.join();
        log("Stopped");
        CloseHandle(event);
        CloseHandle(single);
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        log(format!("Failed {e:#}"));
        std::process::exit(1)
    }
}

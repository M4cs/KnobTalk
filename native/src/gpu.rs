//! Keep CUDA and its native allocations out of the resident tray process.
//! The only transport is a pair of inherited anonymous pipes. No ports or files.
use crate::{audio, model};
use anyhow::{Result, ensure};
use std::{
    env,
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const MAGIC: &[u8; 4] = b"KT01";
const MAX_SAMPLES: usize = 16000 * 18;
const MAX_TEXT: usize = 64 * 1024;
pub struct Worker {
    child: Child,
}

impl Worker {
    pub fn start() -> Result<Self> {
        let mut cmd = Command::new(env::current_exe()?);
        cmd.arg("--gpu-worker");
        if env::args().any(|a| a == "--self-test") {
            cmd.arg("--self-test");
        }
        let child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let mut worker = Self { child };
        let mut ready = [0; 4];
        worker
            .child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)?;
        ensure!(&ready == MAGIC, "GPU worker did not initialize");
        Ok(worker)
    }
    pub fn decode(&mut self, x: &[f32], end: bool) -> Result<String> {
        ensure!(!x.is_empty() && x.len() <= MAX_SAMPLES);
        let w = self.child.stdin.as_mut().unwrap();
        let header = (x.len() as u32) << 1 | u32::from(end);
        w.write_all(&header.to_le_bytes())?;
        let pcm: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
        w.write_all(&pcm)?;
        w.flush()?;
        let r = self.child.stdout.as_mut().unwrap();
        let mut size = [0; 4];
        r.read_exact(&mut size)?;
        let n = u32::from_le_bytes(size) as usize;
        ensure!(n <= MAX_TEXT, "Invalid GPU response");
        let mut data = vec![0; n];
        r.read_exact(&mut data)?;
        Ok(String::from_utf8(data)?)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        // EOF lets the child shut down normally, including if the tray exits.
        drop(self.child.stdin.take());
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(8))
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn samples(header: u32, r: &mut impl Read) -> Result<(Vec<f32>, bool)> {
    let n = (header >> 1) as usize;
    ensure!((1..=MAX_SAMPLES).contains(&n), "Invalid sample count");
    let mut buf = vec![0; n * 4];
    r.read_exact(&mut buf)?;
    let data = buf
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    Ok((data, header & 1 != 0))
}
pub fn serve() -> Result<()> {
    let rt = crate::runtime()?;
    let mut engine = model::load(&rt)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    output.write_all(MAGIC)?;
    output.flush()?;
    let mut header = [0; 4];
    while input.read_exact(&mut header).is_ok() {
        let (x, end) = samples(u32::from_le_bytes(header), &mut input)?;
        let s = audio::decode(&mut engine, x, end)?;
        ensure!(s.len() <= MAX_TEXT);
        output.write_all(&(s.len() as u32).to_le_bytes())?;
        output.write_all(s.as_bytes())?;
        output.flush()?;
    }
    Ok(())
}
#[test]
fn frame_sizes() {
    let pcm = 0.125f32.to_le_bytes();
    assert_eq!(samples(3, &mut &pcm[..]).unwrap(), (vec![0.125], true));
    assert_eq!(samples(2, &mut &pcm[..]).unwrap(), (vec![0.125], false));
    for h in [0, 1, 4, u32::MAX] {
        assert!(samples(h, &mut &pcm[..]).is_err())
    }
}

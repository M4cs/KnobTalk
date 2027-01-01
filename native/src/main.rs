//! Local, single-utterance speech worker. Keep CUDA initialized across idle
//! periods but drop both ONNX sessions when the parent sends SLEEP.
use ort::{
    environment::Environment,
    ep::{ArenaExtendStrategy, CUDA, cuda::ConvAlgorithmSearch},
    session::builder::{GraphOptimizationLevel, SessionBuilder},
};
use parakeet_rs::{ExecutionConfig, ParakeetTDT, Transcriber};
use std::{
    env,
    error::Error,
    io::{self, Read, Write},
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const LOAD: i32 = -1;
const SLEEP: i32 = 0;
const SAMPLE_RATE: u32 = 16_000;
const MAX_BYTES: i32 = SAMPLE_RATE as i32 * 4 * 60;

fn configure(builder: SessionBuilder) -> ort::Result<SessionBuilder> {
    // Extended fusion can give invalid output with this mixed-precision encoder.
    Ok(builder
        .with_intra_threads(2)?
        .with_inter_threads(1)?
        .with_intra_op_spinning(false)?
        .with_optimization_level(GraphOptimizationLevel::Level1)?)
}

fn load(rt: &Environment) -> Result<ParakeetTDT> {
    // Register the GPU explicitly to constrain arena growth and reject silent
    // CPU fallback. The small per-token joint runs locally on two CPU threads.
    let encoder = ExecutionConfig::new()
        .with_environment(rt.clone())
        .with_custom_configure(|builder| {
            let gpu = CUDA::default()
                .with_arena_extend_strategy(ArenaExtendStrategy::SameAsRequested)
                .with_conv_algorithm_search(ConvAlgorithmSearch::Heuristic)
                .with_tf32(true)
                .build()
                .error_on_failure();
            Ok(configure(builder)?.with_execution_providers([gpu])?)
        });
    let joint = ExecutionConfig::new()
        .with_environment(rt.clone())
        .with_custom_configure(configure);
    Ok(ParakeetTDT::from_pretrained_with_joint_config(
        Path::new("ultra"),
        Some(encoder),
        Some(joint),
    )?)
}

fn samples(mut input: impl Read, size: i32) -> Result<Vec<f32>> {
    if !(4..=MAX_BYTES).contains(&size) || size % 4 != 0 {
        return Err("Invalid audio size".into());
    }
    let mut data = vec![0u8; size as usize];
    input.read_exact(&mut data)?;
    Ok(data
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]]))
        .collect())
}

fn main() -> Result<()> {
    // Suppress loader error dialogs in this background process. On error the
    // parent can fall back to the Python helper with its own known-good DLLs.
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }
        SetErrorMode(0x8003);
    }

    let dll = env::current_exe()?.with_file_name("onnxruntime.dll");
    let rt = ort::init_from(dll)?.build()?;
    let mut model = None;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut header = [0u8; 4];
    while input.read_exact(&mut header).is_ok() {
        let response = match i32::from_le_bytes(header) {
            LOAD => {
                model = Some(load(&rt)?);
                "ready".to_owned()
            }
            SLEEP => {
                model = None;
                "idle".to_owned()
            }
            size => {
                let data = samples(&mut input, size)?;
                model
                    .as_mut()
                    .ok_or("Model is idle")?
                    .transcribe_samples(data, SAMPLE_RATE, 1, None)?
                    .text
            }
        };
        writeln!(output, "{}", serde_json::to_string(&response)?)?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_little_endian_audio() {
        let data = 0.25f32.to_le_bytes();
        assert_eq!(samples(&data[..], 4).unwrap(), vec![0.25]);
        for invalid in [-2, 0, 1, 3, 5, 8, MAX_BYTES + 4] {
            assert!(samples(&data[..], invalid).is_err());
        }
    }
}

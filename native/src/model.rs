use anyhow::Result;
use ort::{
    environment::Environment,
    ep::{ArenaExtendStrategy, CUDA, cuda::ConvAlgorithmSearch},
    session::builder::{GraphOptimizationLevel, SessionBuilder},
};
use parakeet_rs::{ExecutionConfig, ParakeetTDT};
use std::path::Path;
fn configure(builder: SessionBuilder) -> ort::Result<SessionBuilder> {
    // Extended fusion can give invalid output with this mixed-precision encoder.
    Ok(builder
        .with_intra_threads(2)?
        .with_inter_threads(1)?
        .with_intra_op_spinning(false)?
        .with_optimization_level(GraphOptimizationLevel::Level1)?)
}

pub fn load(rt: &Environment) -> Result<ParakeetTDT> {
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
    ParakeetTDT::from_pretrained_with_joint_config(Path::new("ultra"), Some(encoder), Some(joint))
        .map_err(|e| anyhow::anyhow!("{e}"))
}

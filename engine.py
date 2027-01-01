import os
from pathlib import Path

BASE = Path(__file__).resolve().parent

os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["OMP_NUM_THREADS"] = "1"
os.environ["OPENBLAS_NUM_THREADS"] = "1"
# Prefer configured CUDA 12 and cuDNN 9 locations, then the system PATH.
cuda_root = (
    Path(os.getenv("ProgramFiles", r"C:\Program Files"))
    / "NVIDIA GPU Computing Toolkit"
    / "CUDA"
)
cudnn_root = Path(os.getenv("ProgramFiles", r"C:\Program Files")) / "NVIDIA" / "CUDNN"
paths = []
for var in ("CUDNN_BIN", "CUDA_PATH"):
    if os.getenv(var):
        candidate = Path(os.environ[var])
        paths.append(candidate if var == "CUDNN_BIN" else candidate / "bin")
paths += sorted(cudnn_root.glob("v9*/bin/12*"), reverse=True)
paths += sorted(cuda_root.glob("v12*/bin"), reverse=True)
paths = [str(d) for d in paths if d.is_dir()]
os.environ["PATH"] = os.pathsep.join([*paths, os.environ["PATH"]])
dirs = [os.add_dll_directory(path) for path in paths]
import numpy as np
import onnx_asr
import onnxruntime as ort

__all__ = ["BASE", "np", "ort", "load"]


def load():
    so = ort.SessionOptions()
    so.intra_op_num_threads = 2
    so.inter_op_num_threads = 1
    so.log_severity_level = 3
    so.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_BASIC
    so.add_session_config_entry("session.intra_op.allow_spinning", "0")
    cpu = dict(providers=["CPUExecutionProvider"], sess_options=so)
    gpu = (
        "CUDAExecutionProvider",
        dict(
            cudnn_conv_algo_search="HEURISTIC",
            arena_extend_strategy="kSameAsRequested",
            use_tf32="1",
        ),
    )
    model = onnx_asr.load_model(
        # Mixed-precision Ultra export. The fp16 encoder is installed under
        # the default name so onnx-asr also finds its fp32 decoder.
        path=BASE / "ultra",
        providers=[gpu, "CPUExecutionProvider"],
        sess_options=so,
        preprocessor_config=cpu,
        resampler_config=cpu,
    )
    if "CUDAExecutionProvider" not in model.asr._encoder.get_providers():
        raise RuntimeError(
            "Parakeet requires a CUDA 12 GPU runtime and cuDNN 9. See README.md."
        )
    return model

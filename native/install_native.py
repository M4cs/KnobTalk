"""Build the optional Rust worker with a private ONNX Runtime on Windows."""

import hashlib
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from zipfile import ZipFile

BASE = Path(__file__).resolve().parent
ORT = "onnxruntime-win-x64-gpu_cuda12-1.32.0"
ORT_SHA = "11b2ee6bc3c25b559503ec52eca14515d6e38dc4c532cc3017644b0f01d83a39"
CUDA_SHA = "c0c6027f01505bfed6c3b21ec546f69c687689aad5f1a377554bc6ca4aa993a8"
CURL = ["curl.exe", "-fsSL", "--proto", "=https", "--retry", "3"]


def extract(archive, digest, names, dest):
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
            raise ValueError(f"Checksum mismatch for {archive.name}")
    with ZipFile(archive) as z:
        for name, filename in names.items():
            with z.open(name) as src, (dest / filename).open("wb") as out:
                shutil.copyfileobj(src, out)


def install(exe, ort, cuda, dest):
    dest.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        staging = Path(tmp)
        extract(
            ort,
            ORT_SHA,
            {
                f"{ORT}/lib/onnxruntime.dll": "onnxruntime.dll",
                f"{ORT}/lib/onnxruntime_providers_shared.dll": "onnxruntime_providers_shared.dll",
                f"{ORT}/lib/onnxruntime_providers_cuda.dll": "onnxruntime_providers_cuda.dll",
                f"{ORT}/LICENSE": "ORT-LICENSE.txt",
                f"{ORT}/ThirdPartyNotices.txt": "ThirdPartyNotices.txt",
            },
            staging,
        )
        extract(
            cuda,
            CUDA_SHA,
            {
                "nvidia/cuda_runtime/bin/cudart64_12.dll": "cudart64_12.dll",
                "nvidia_cuda_runtime_cu12-12.8.90.dist-info/License.txt": "CUDA-License.txt",
            },
            staging,
        )
        for item in staging.iterdir():
            item.replace(dest / item.name)
        shutil.copyfile(exe, staging / exe.name)
        (staging / exe.name).replace(dest / exe.name)


def main():
    if os.name != "nt":
        raise SystemExit("This build targets Windows x64.")
    target = BASE / "target"
    subprocess.run(
        ["cargo", "build", "--locked", "--release", "--target-dir", str(target)],
        cwd=BASE,
        check=True,
    )
    exe = target / "release/knobtalk-asr.exe"
    with tempfile.TemporaryDirectory() as tmp:
        ort, cuda = Path(tmp) / "ort.zip", Path(tmp) / "cuda.whl"
        subprocess.run(
            [
                *CURL,
                f"https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/{ORT}.zip",
                "-o",
                str(ort),
            ],
            check=True,
        )
        meta = json.loads(
            subprocess.check_output(
                [*CURL, "https://pypi.org/pypi/nvidia-cuda-runtime-cu12/12.8.90/json"]
            )
        )
        url = next(
            f["url"]
            for f in meta["urls"]
            if f["digests"]["sha256"] == CUDA_SHA
            and f["url"].startswith("https://files.pythonhosted.org/")
        )
        subprocess.run([*CURL, url, "-o", str(cuda)], check=True)
        install(exe, ort, cuda, BASE.parent / "runtime")
    print("Rust speech worker installed. Launch KnobTalk normally.")


if __name__ == "__main__":
    main()

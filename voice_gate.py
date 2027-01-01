"""Reject non-speech before ASR and require strong evidence for short acknowledgements."""

import re

from engine import BASE, np, ort

opt = ort.SessionOptions()
opt.intra_op_num_threads = 1
opt.inter_op_num_threads = 1
opt.add_session_config_entry("session.intra_op.allow_spinning", "0")
vad = ort.InferenceSession(
    str(BASE / "voice" / "silero_vad.onnx"),
    sess_options=opt,
    providers=["CPUExecutionProvider"],
)
sr = np.array(16000, dtype=np.int64)


def evidence(samples):
    # Evaluate contiguous 32 ms frames with 4 ms of history, restarting each segment.
    n = len(samples)
    x = np.pad(samples, (64, (-n) % 512 + 1024)).astype(np.float32)
    state = np.zeros((2, 1, 128), np.float32)
    scores = []
    for i in range(0, len(x) - 64, 512):
        prob, state = vad.run(
            None, {"input": x[None, i : i + 576], "state": state, "sr": sr}
        )
        scores.append(float(prob[0, 0]))
        if len(scores) >= 8 and min(scores[-6:]) > 0.87:
            return 2
    a = np.array(scores)
    if len(a) < 5:
        return 0
    if np.max(np.convolve(a, np.ones(5) / 5, "valid")) > 0.84 and max(a) > 0.93:
        return 2
    if np.max(np.convolve(a, np.ones(4) / 4, "valid")) > 0.58:
        return 1
    return 0


def accept(text, level):
    if not level:
        return False
    short = re.fullmatch(
        r"(yeah|yep|yes|uh|ah|um|hm+|okay|ok|you|oh|no|thanks|thank you)[\s.,!?]*",
        text.strip(),
        re.I,
    )
    return not short or level == 2

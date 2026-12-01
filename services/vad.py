"""人声检测(VAD):这段录音里有没有人说话。

识别模型对「没有人说话」的输入不会老实地返回空串(见 services/stt_engine.py 的「静音与
幻觉」)。以前只按能量判静音,于是有两头的毛病:底噪、风扇、嗡声过得了能量闸,模型就编
出字来;录音电平低的麦克风又会被当成静音,说了话也没有字。这里用 Silero VAD v6.3 判断
「像不像人声」,和响度无关。

**为什么自己写前向,不装 onnxruntime / 用 torch**:模型很小(31 万个参数:一层 STFT、四层
一维卷积、一个 128 维的 LSTM),用 numpy 几十行就写完了,和官方 ONNX 的输出逐帧差在 2e-5
以内。换来的是零新增依赖:三个平台、有没有显卡都不用管,也不用为它多装 13–16 MB 的
onnxruntime,或者 import 一次 torch(几秒,N 卡上还白占几百 MB 显存——量化版 Qwen3-ASR
正是为了避开它)。权重是官方仓库里的 `silero_vad_16k.safetensors`(1.2 MB,MIT),原样
放在 services/assets/silero_vad/,不联网下载。

判定只要「整段里有没有」,所以一听到有把握的人声就停,平常说一句话只算开头几百毫秒。
"""

from __future__ import annotations

import json
import logging
import struct
from pathlib import Path
from typing import Any

logger = logging.getLogger("stt-server")

# 三个阈值,用在「整段里最像人声的那一帧」上。是 2026-12 用 2000 多条录音量出来的:一边是
# 白噪声、嗡声、风扇、键盘、钟表、呼吸、咳嗽、电器,一边是 1700 多条说话(轻声、气声、只说
# 一个字、前后几秒停顿),识别模型是 Qwen3-ASR-1.7B GGUF。

#: 低于它就是没人说话,不跑识别模型。
SPEECH_IMPOSSIBLE = 0.2
#: 不到它,而且识别模型自己也说没听到人声,才算没人说话;到了它,模型说没有也再听一遍。
SPEECH_LIKELY = 0.5
#: 不低于它就当作确实有人说话,按指定的语言直接识别。
SPEECH_CERTAIN = 0.9

WEIGHTS = Path(__file__).parent / "assets" / "silero_vad" / "silero_vad_16k.safetensors"

SAMPLE_RATE = 16000
#: 一帧 512 个采样(32 毫秒),前面带上一帧的最后 64 个采样当上文。
FRAME = 512
CONTEXT = 64
#: 一次编码多少帧(约 1 秒)。算完一批看一眼,听到人声就不再往下算。
BLOCK = 32


def read_safetensors(path: Path) -> dict[str, Any]:
    """safetensors 文件 → {名字: 数组}。格式就是「长度 + JSON 头 + 连续的数据」,不值得为它加依赖。"""
    import numpy as np

    raw = path.read_bytes()
    (size,) = struct.unpack("<Q", raw[:8])
    header = json.loads(raw[8 : 8 + size])
    body = memoryview(raw)[8 + size :]
    out = {}
    for name, info in header.items():
        if name == "__metadata__":
            continue
        if info["dtype"] != "F32":
            raise ValueError(f"{path.name}: unexpected dtype {info['dtype']} for {name}")
        start, end = info["data_offsets"]
        out[name] = np.frombuffer(body[start:end], dtype="<f4").reshape(info["shape"])
    return out


class SileroVAD:
    """Silero VAD v6.3(16 kHz)的 numpy 前向。没有可变状态,每次调用都从头算起。"""

    def __init__(self, path: Path = WEIGHTS):
        w = read_safetensors(path)
        # (输入采样, 258):前 129 列是实部,后 129 列是虚部
        self._stft = w["stft_conv.weight"][:, 0, :].T.copy()
        # 卷积核摊平成 (输入通道 × 3, 输出通道),卷积就成了矩阵乘法
        self._convs = []
        for i, stride in ((1, 1), (2, 2), (3, 2), (4, 1)):
            weight = w[f"conv{i}.weight"]
            self._convs.append(
                (weight.reshape(weight.shape[0], -1).T.copy(), w[f"conv{i}.bias"].copy(), stride)
            )
        self._lstm_in = w["lstm_cell.weight_ih"].T.copy()
        self._lstm_hidden = w["lstm_cell.weight_hh"].T.copy()
        self._lstm_bias = w["lstm_cell.bias_ih"] + w["lstm_cell.bias_hh"]
        self._out_weight = w["final_conv.weight"][0, :, 0].copy()
        self._out_bias = float(w["final_conv.bias"][0])

    def _encode(self, frames):
        """(帧数, 576 个采样) → (帧数, 128) 的特征。"""
        import numpy as np

        # 右边按反射补 64 个采样,切成 4 个 256 点的窗(步长 128)
        x = np.concatenate([frames, frames[:, -2 : -CONTEXT - 2 : -1]], axis=1)
        x = np.stack([x[:, i * 128 : i * 128 + 256] for i in range(4)], axis=1)
        spec = x @ self._stft
        y = np.sqrt(spec[..., :129] ** 2 + spec[..., 129:] ** 2)  # (帧, 时间, 通道)
        for weight, bias, stride in self._convs:
            count, steps, channels = y.shape
            padded = np.zeros((count, steps + 2, channels), dtype=np.float32)
            padded[:, 1:-1] = y
            windows = [
                padded[:, i : i + 3].transpose(0, 2, 1).reshape(count, -1)
                for i in range(0, steps, stride)
            ]
            y = np.maximum(np.stack(windows, axis=1) @ weight + bias, 0)
        return y[:, 0]

    def probabilities(self, audio, enough: float = 2.0):
        """每一帧(32 毫秒)是人声的概率。某一批里出现了不低于 `enough` 的,就算到这一批为止。"""
        import numpy as np

        samples = np.asarray(audio, dtype=np.float32)
        if samples.size == 0:
            return np.zeros(0, dtype=np.float32)
        padding = np.zeros(-len(samples) % FRAME, dtype=np.float32)
        samples = np.concatenate([np.zeros(CONTEXT, dtype=np.float32), samples, padding])
        count = (len(samples) - CONTEXT) // FRAME
        frames = np.lib.stride_tricks.sliding_window_view(samples, CONTEXT + FRAME)[::FRAME][:count]

        def sigmoid(x):
            return 1.0 / (1.0 + np.exp(-np.clip(x, -60, 60)))

        hidden = np.zeros(128, dtype=np.float32)
        cell = np.zeros(128, dtype=np.float32)
        out: list[Any] = []
        for start in range(0, count, BLOCK):
            features = self._encode(frames[start : start + BLOCK]) @ self._lstm_in + self._lstm_bias
            states = np.empty((len(features), 128), dtype=np.float32)
            for i, row in enumerate(features):
                gates = row + hidden @ self._lstm_hidden
                cell = sigmoid(gates[128:256]) * cell + sigmoid(gates[:128]) * np.tanh(
                    gates[256:384]
                )
                hidden = sigmoid(gates[384:]) * np.tanh(cell)
                states[i] = hidden
            probs = sigmoid(np.maximum(states, 0) @ self._out_weight + self._out_bias)
            out.append(probs)
            if probs.max() >= enough:
                break
        return np.concatenate(out)


_vad: SileroVAD | None = None
_broken = False


def speech_probability(audio, enough: float = 2.0) -> float | None:
    """整段 16 kHz 的 float32 音频里,最像人声的那一帧的概率(0–1)。

    达到 `enough` 就不再往下听,返回值只保证「不低于它」。检测器用不了(权重文件缺了、坏了)
    时返回 None:判不了的一律当作有人说话,宁可放过,不能把真说的话吃掉。
    """
    global _vad, _broken
    if _broken:
        return None
    try:
        if _vad is None:
            _vad = SileroVAD()
        probs = _vad.probabilities(audio, enough)
        return float(probs.max()) if probs.size else 0.0
    except Exception as e:  # noqa: BLE001 - 检测器坏了不能连累识别
        _broken = True
        logger.warning(
            f"Voice activity detection is unavailable ({e}); falling back to energy only"
        )
        return None

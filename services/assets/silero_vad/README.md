# Silero VAD v6.3 的权重

`silero_vad_16k.safetensors` 原样取自 [snakers4/silero-vad](https://github.com/snakers4/silero-vad) 的
`v6.3` 标签(`src/silero_vad/data/`),MIT 许可(见同目录的 `LICENSE`)。

- 大小 1,239,740 字节,sha256 `64cf7fecff23d5f1c4053940a94290b21959efae78b32b6e535f69758591797d`
- 前向是 `services/vad.py` 里用 numpy 写的,和官方 ONNX(`silero_vad_16k_op15.onnx`)逐帧差不到 1e-4
- 不走 git-lfs(`.gitattributes` 里单独写了一条):没装 git-lfs 的机器拉到的会是指针文件

换新版本时:替换这两个文件,更新 `tests/test_no_speech.py` 里的大小、sha256 和参考概率,
**重新核对 `services/vad.py` 里的三个阈值**(上游说 v6.3 在同一阈值上比 v6.2 严一些)。

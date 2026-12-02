#!/usr/bin/env python3
"""
Voice Input Framework - Pytest 配置
"""

import sys
from pathlib import Path

import pytest

# 确保项目根目录在 Python 路径中
project_root = Path(__file__).parent.parent
sys.path.insert(0, str(project_root))


def pytest_configure(config):
    """注册自定义标记"""
    config.addinivalue_line(
        "markers", "integration: mark test as integration test (requires conda env)"
    )
    config.addinivalue_line("markers", "slow: mark test as slow running")
    config.addinivalue_line(
        "markers", "real_vad: run the real voice activity detector (the default is to skip it)"
    )


@pytest.fixture(autouse=True)
def assume_someone_spoke(request, monkeypatch):
    """默认当作「有人说话」。

    别处的测试拿正弦波、全 1 当录音,要的只是「引擎跑了一遍」;真的人声检测会说那不是人声。
    要真检测器的测试打上 `@pytest.mark.real_vad`。
    """
    if request.node.get_closest_marker("real_vad"):
        return
    from services import vad

    monkeypatch.setattr(vad, "speech_probability", lambda audio, enough=2.0: 1.0)

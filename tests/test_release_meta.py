"""scripts/release_meta.py:这次「Build and Release」出正式版、测试版,还是只构建。

钉住的是会直接影响用户的几条:正式 tag 的行为和加测试通道之前一样;带别的后缀的 tag
不会被当成正式版发出去;测试版号必须比最新正式版大(否则测试通道上的人收不到)。
"""

import importlib.util
from pathlib import Path

import pytest

project_dir = Path(__file__).parent.parent


def _load():
    spec = importlib.util.spec_from_file_location(
        "release_meta", project_dir / "scripts" / "release_meta.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


meta = _load()
resolve = meta.resolve
MetaError = meta.MetaError


class TestStableIsUnchanged:
    def test_a_stable_tag_publishes_a_stable_release(self):
        assert resolve("refs/tags/v2.8.3", "", False, None) == {
            "channel": "stable",
            "version": "",
            "tag": "",
            "publish": "true",
        }

    def test_a_manual_run_without_a_beta_version_only_builds(self):
        for publish in (False, True):
            out = resolve("refs/heads/main", "", publish, "2.8.2")
            assert out["channel"] == "stable"
            assert out["publish"] == "false"


class TestBeta:
    def test_a_beta_tag_publishes_a_prerelease(self):
        assert resolve("refs/tags/v2.9.0-beta.1", "", False, "2.8.2") == {
            "channel": "beta",
            "version": "2.9.0-beta.1",
            "tag": "v2.9.0-beta.1",
            "publish": "true",
        }

    def test_a_manual_beta_publishes_only_when_asked(self):
        dry = resolve("refs/heads/feat/x", "2.9.0-beta.2", False, "2.8.2")
        assert dry["channel"] == "beta" and dry["publish"] == "false"
        assert dry["version"] == "2.9.0-beta.2" and dry["tag"] == "v2.9.0-beta.2"
        real = resolve("refs/heads/feat/x", " v2.9.0-beta.2 ", True, "2.8.2")
        assert real["publish"] == "true" and real["version"] == "2.9.0-beta.2"

    @pytest.mark.parametrize(
        "tag",
        ["v2.9.0-rc1", "v2.9.0-beta", "v2.9.0-beta.0", "v2.9.0-Beta.1", "v2.9", "vnext"],
    )
    def test_tags_that_are_neither_stable_nor_beta_are_refused(self, tag):
        # 以前带后缀的 tag 会被当成正式版发出去、成为「最新 release」。
        with pytest.raises(MetaError):
            resolve(f"refs/tags/{tag}", "", False, "2.8.2")

    @pytest.mark.parametrize("version", ["2.9.0", "2.9.0-rc.1", "2.9.0-beta.01", "beta.1", ""])
    def test_bad_manual_beta_versions_are_refused(self, version):
        if not version:
            # 空 = 只构建,不是错误
            assert resolve("refs/heads/main", version, True, "2.8.2")["channel"] == "stable"
            return
        with pytest.raises(MetaError):
            resolve("refs/heads/main", version, True, "2.8.2")

    def test_a_beta_tag_with_a_manual_version_too_is_ambiguous(self):
        with pytest.raises(MetaError):
            resolve("refs/tags/v2.9.0-beta.1", "2.9.0-beta.2", True, "2.8.2")

    @pytest.mark.parametrize("version", ["2.8.2-beta.1", "2.8.1-beta.9", "2.7.0-beta.1"])
    def test_a_beta_must_be_newer_than_the_latest_stable_release(self, version):
        with pytest.raises(MetaError, match="2.8.3|2.9.0"):
            resolve("refs/heads/main", version, True, "2.8.2")

    def test_publishing_needs_the_latest_stable_version(self):
        with pytest.raises(MetaError):
            resolve("refs/tags/v2.9.0-beta.1", "", False, None)
        # 只构建时取不到也行(只是不核对)。
        assert resolve("refs/heads/main", "2.9.0-beta.1", False, None)["publish"] == "false"


def test_versions_sort_like_semver():
    """和客户端更新器(semver)的顺序一致。"""
    order = ["2.8.2", "2.9.0-beta.1", "2.9.0-beta.2", "2.9.0-beta.10", "2.9.0", "2.10.0-beta.1"]
    keys = [meta.version_key(v) for v in order]
    assert keys == sorted(keys)
    assert len(set(keys)) == len(keys)

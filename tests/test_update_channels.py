"""客户端更新通道:客户端读的地址和发版流程写的地方要对得上。

客户端(gui/src-tauri/src/update.rs、tauri.conf.json)和发版流程
(.github/workflows/build-release.yml、scripts/)各写一半,任何一边改了另一边没跟上,
测试通道就悄悄失效——或者更糟,测试版被推给正式通道的所有人。这里只看文本,不跑构建。
"""

import importlib.util
import json
import re
from pathlib import Path

project_dir = Path(__file__).parent.parent
WORKFLOW = (project_dir / ".github" / "workflows" / "build-release.yml").read_text(
    encoding="utf-8"
)
UPDATE_RS = (project_dir / "gui" / "src-tauri" / "src" / "update.rs").read_text(encoding="utf-8")
TAURI_CONF = json.loads(
    (project_dir / "gui" / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8")
)


def _load(name):
    spec = importlib.util.spec_from_file_location(name, project_dir / "scripts" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _beta_channel_tag() -> str:
    m = re.search(r"^\s*BETA_CHANNEL_TAG:\s*([\w.-]+)\s*$", WORKFLOW, re.MULTILINE)
    assert m, "build-release.yml 里找不到 BETA_CHANNEL_TAG"
    return m.group(1)


def _beta_endpoint() -> str:
    m = re.search(r'pub const BETA_ENDPOINT: &str =\s*"([^"]+)"', UPDATE_RS)
    assert m, "update.rs 里找不到 BETA_ENDPOINT"
    return m.group(1)


def _job(name: str) -> str:
    """workflow 里某个 job 的整段文本(到下一个顶格两空格的 job 为止)。"""
    m = re.search(rf"^  {name}:\n(.*?)(?=^  [\w-]+:\n|\Z)", WORKFLOW, re.MULTILINE | re.DOTALL)
    assert m, f"build-release.yml 里找不到 job {name}"
    return m.group(1)


def test_the_client_reads_the_beta_manifest_where_ci_writes_it():
    repo = _load("generate_latest_json").REPO
    assert _beta_endpoint() == (
        f"https://github.com/{repo}/releases/download/{_beta_channel_tag()}/latest.json"
    )


def test_the_stable_channel_is_the_latest_release():
    endpoints = TAURI_CONF["plugins"]["updater"]["endpoints"]
    assert endpoints == [_load("release_meta").STABLE_MANIFEST]
    assert endpoints[0].endswith("/releases/latest/download/latest.json")


def test_the_beta_channel_tag_cannot_trigger_a_release():
    # 推 v* 才会触发发版;测试通道那个 release 的 tag 不能长得像版本号。
    assert not _beta_channel_tag().startswith("v")


def test_betas_never_go_through_the_stable_release_job():
    release = _job("release")
    assert "needs.meta.outputs.channel == 'stable'" in release
    for job in ("build-python-windows", "build-python-macos"):
        assert "needs.meta.outputs.channel == 'stable'" in _job(job), job


def test_betas_and_the_channel_release_never_become_the_latest_release():
    beta = _job("release-beta")
    assert "prerelease: true" in beta
    assert "make_latest: false" in beta
    assert re.search(r'gh release create "\$BETA_CHANNEL_TAG" --prerelease --latest=false', beta)
    # 不发布(手动触发不勾 publish)时不能建 release、不能动测试通道。
    for step in ("Create pre-release", "Point the beta channel at this release"):
        m = re.search(rf"- name: {re.escape(step)}\n\s+if: env.PUBLISH == 'true'", beta)
        assert m, f"「{step}」这一步不发布时也会跑"

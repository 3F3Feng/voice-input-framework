#!/usr/bin/env python3
"""决定这次「Build and Release」出的是正式版还是测试版、版本号是多少、要不要发布。

在 build-release.yml 的 `meta` job 里跑,结果写进 $GITHUB_OUTPUT,后面的 job 都看它:

    channel = stable | beta
    version = 2.9.0-beta.1(测试版);正式版和「只构建」时为空,版本号照旧由各 job 自己取
    tag     = v<version>(测试版),否则为空
    publish = true | false

几种触发方式:

1. 推正式 tag `v2.8.3` → stable,发布。和加测试通道之前完全一样。
2. 推测试 tag `v2.9.0-beta.1`(可以打在任何分支的提交上,比如测试分支)→ beta,
   发 pre-release,并更新测试通道的清单。
3. 手动触发(workflow_dispatch):
   - 填了 `beta_version` → beta。勾了 `publish` 才发布;不勾只构建,用来验证打包。
   - 没填 → 和以前一样只构建、不发布。正式版只能推 tag 发。

测试版的版本号只认 `X.Y.Z-beta.N`(N 从 1 起),而且必须比最新正式版大:客户端的
更新器按 semver 比较,`2.8.2 < 2.9.0-beta.1 < 2.9.0-beta.2 < 2.9.0`。比正式版还小的
测试版,测试通道上的人永远收不到。
"""

from __future__ import annotations

import json
import os
import re
import sys
import urllib.request

#: 正式通道的清单(和 gui/src-tauri/tauri.conf.json 里 updater 的端点是同一个)。
STABLE_MANIFEST = (
    "https://github.com/3F3Feng/voice-input-framework/releases/latest/download/latest.json"
)

_NUM = r"(0|[1-9]\d*)"
STABLE_RE = re.compile(rf"^{_NUM}\.{_NUM}\.{_NUM}$")
BETA_RE = re.compile(rf"^{_NUM}\.{_NUM}\.{_NUM}-beta\.([1-9]\d*)$")


class MetaError(Exception):
    """这次触发的参数不对,不能出版本。"""


def version_key(version: str) -> tuple[int, ...]:
    """按 semver 排序用的键。只认本仓库发的两种号:`X.Y.Z` 和 `X.Y.Z-beta.N`。

    同一个 X.Y.Z 下测试版排在正式版前面:(X, Y, Z, 0, N) < (X, Y, Z, 1)。
    """
    m = STABLE_RE.match(version)
    if m:
        return tuple(int(g) for g in m.groups()) + (1,)
    m = BETA_RE.match(version)
    if m:
        major, minor, patch, n = (int(g) for g in m.groups())
        return (major, minor, patch, 0, n)
    raise MetaError(f"认不出版本号 {version!r}(要么 X.Y.Z,要么 X.Y.Z-beta.N)")


def resolve(
    ref: str,
    beta_version: str,
    publish: bool,
    stable_latest: str | None,
) -> dict[str, str]:
    """`ref`:触发的 git ref(`refs/tags/v…` 或分支);`beta_version` / `publish`:手动触发
    时填的;`stable_latest`:最新正式版的版本号,取不到是 None。"""
    beta_version = beta_version.strip()
    if beta_version[:1] in ("v", "V"):
        beta_version = beta_version[1:]

    if ref.startswith("refs/tags/v"):
        if beta_version:
            raise MetaError("在 tag 上触发时版本号由 tag 决定,不要再填 beta_version")
        version = ref[len("refs/tags/v") :]
        if STABLE_RE.match(version):
            # 正式版:后面的流程和加测试通道之前一样,版本号的核对也还在 release job 里。
            return {"channel": "stable", "version": "", "tag": "", "publish": "true"}
        if not BETA_RE.match(version):
            raise MetaError(
                f"tag v{version} 既不是正式版号(v2.9.0),也不是测试版号(v2.9.0-beta.1)。"
                "带别的后缀的 tag 不会发布,免得被当成正式版推给所有人。"
            )
        publish = True
    elif beta_version:
        if not BETA_RE.match(beta_version):
            raise MetaError(
                f"beta_version {beta_version!r} 不是测试版号,要写成 2.9.0-beta.1 这样"
            )
        version = beta_version
    else:
        # 手动触发、没填测试版号:只构建,不发布(以前的行为)。
        return {"channel": "stable", "version": "", "tag": "", "publish": "false"}

    if stable_latest is None:
        if publish:
            raise MetaError("取不到最新正式版的版本号,没法确认测试版号比它大,不发布")
        print(f"::warning::取不到最新正式版的版本号,没核对 {version} 是否比它大")
    elif version_key(version) <= version_key(stable_latest):
        raise MetaError(
            f"测试版 {version} 不比最新正式版 {stable_latest} 新,测试通道上的人收不到它。"
            f"测试版号要用下一个正式版的号,比如 {_next_minor(stable_latest)}-beta.1"
        )
    return {
        "channel": "beta",
        "version": version,
        "tag": f"v{version}",
        "publish": "true" if publish else "false",
    }


def _next_minor(stable: str) -> str:
    m = STABLE_RE.match(stable)
    if not m:
        return "X.Y.Z"
    major, minor, _ = (int(g) for g in m.groups())
    return f"{major}.{minor + 1}.0"


def fetch_stable_latest(url: str = STABLE_MANIFEST) -> str | None:
    try:
        with urllib.request.urlopen(url, timeout=30) as resp:
            version = json.load(resp).get("version")
    except Exception as e:  # 网络、404、不是 JSON:都当作取不到
        print(f"取最新正式版的清单失败: {e}")
        return None
    if isinstance(version, str) and STABLE_RE.match(version.strip()):
        return version.strip()
    print(f"最新正式版清单里的版本号认不出来: {version!r}")
    return None


def main() -> None:
    ref = os.environ.get("GITHUB_REF", "")
    beta_version = os.environ.get("INPUT_BETA_VERSION", "")
    publish = os.environ.get("INPUT_PUBLISH", "").strip().lower() == "true"
    is_beta_tag = ref.startswith("refs/tags/v") and "-" in ref
    stable_latest = fetch_stable_latest() if (beta_version.strip() or is_beta_tag) else None
    if publish and not beta_version.strip() and not ref.startswith("refs/tags/"):
        print("::warning::没填 beta_version,publish 不起作用:正式版只能推 tag 发布")

    try:
        meta = resolve(ref, beta_version, publish, stable_latest)
    except MetaError as e:
        print(f"::error::{e}")
        sys.exit(1)

    for key, value in meta.items():
        print(f"{key}={value}")
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a", encoding="utf-8") as fh:
            for key, value in meta.items():
                fh.write(f"{key}={value}\n")


if __name__ == "__main__":
    main()

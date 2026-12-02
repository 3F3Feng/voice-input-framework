#!/usr/bin/env python3
"""口述数字转阿拉伯数字(services/spoken_numbers.py)的检查,不用模型也能跑。

三套句子:

- **stress**:140 句自动生成的带数字句子(固定随机种子:手机号、编号、金额、百分比、版本号、
  数量、英文金额),按**值**判:写成数字且值对 / 留着汉字或英文词 / 值写错;
- **challenge**:专门挑刺的句子(约数、成语、人名地名、歌名、型号、钟点、日期、省略单位、
  中间带零、比分、逐位念的、英文 oh / double / hundred and……),预期逐句标在句子里
  (tools/spoken_number_challenge.txt);
- **fix**:改口、列举、步骤、口述的指令里带着数字的句子。只有过了模型才看得出好坏:数字
  先转好之后,还能不能只留最后的说法、排成列表、不照着指令做。

    python tools/spoken_number_eval.py                 # 只过规则(stress、challenge)
    python tools/spoken_number_eval.py --port 7645     # 过一个已经启动的 LLM 服务(stress、fix)

过服务时要和「不转」比,另起一个设了 VIF_SPOKEN_NUMBERS=0 的实例。服务怎么起见
tools/llm_dictation_eval.py。这里的句子和规则是同一个人写的(challenge 的前一批预期写在规则
之前),不能当成真实听写上的准确率。
"""

from __future__ import annotations

import argparse
import json
import random
import re
import sys
import urllib.request
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
for _p in (REPO, REPO / "tools"):
    if str(_p) not in sys.path:
        sys.path.insert(0, str(_p))

import llm_dictation_eval as de  # noqa: E402

# ── stress:自动生成的 140 句 ──

CN_DIGITS = "零一二三四五六七八九"
EN_SMALL = (
    "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen "
    "fifteen sixteen seventeen eighteen nineteen"
).split()
EN_TENS = "x x twenty thirty forty fifty sixty seventy eighty ninety".split()


def read_cn(n: int) -> str:
    """整数的口语读法(两千、两万;十几不读「一十」)。"""
    if n == 0:
        return "零"

    def section(k: int) -> str:
        out, zero = "", False
        for u, name in ((1000, "千"), (100, "百"), (10, "十"), (1, "")):
            d, k = divmod(k, u)
            if d:
                out += "零" if zero else ""
                zero = False
                out += ("两" if d == 2 and u >= 1000 else CN_DIGITS[d]) + name
            elif out:
                zero = True
        return out

    big, small = divmod(n, 10000)
    if big:
        out = ("两" if big == 2 else section(big)) + "万"
        if small:
            out += ("零" if small < 1000 else "") + section(small)
    else:
        out = section(small)
    return out[1:] if out.startswith("一十") else out


def read_digits(s: str) -> str:
    return "".join(CN_DIGITS[int(c)] for c in s)


def read_en(n: int) -> str:
    if n < 20:
        return EN_SMALL[n]
    if n < 100:
        return EN_TENS[n // 10] + (" " + EN_SMALL[n % 10] if n % 10 else "")
    if n < 1000:
        return EN_SMALL[n // 100] + " hundred" + (" " + read_en(n % 100) if n % 100 else "")
    return read_en(n // 1000) + " thousand" + (" " + read_en(n % 1000) if n % 1000 else "")


@dataclass
class Stress:
    kind: str
    text: str
    num: str


def stress_cases() -> list[Stress]:
    """每次都是同样的 140 句(改了取数的先后顺序就不是了)。"""
    rng = random.Random(20261201)
    between, pick = rng.randint, rng.choice
    cases: list[Stress] = []

    def add(kind: str, templates: list[str], spoken: list[str], num: str) -> None:
        cases.append(Stress(kind, pick(templates).format(*spoken), num))

    def digits(k: int) -> str:
        return "".join(str(between(0, 9)) for _ in range(k))

    phone = [
        "他的手机号是{}，你加一下。",
        "快递打{}这个电话。",
        "回头你联系{}，找小王。",
        "我新号码是{}，存一下。",
    ]
    for _ in range(20):
        p = "1" + pick("35789") + digits(9)
        add("手机号", phone, [read_digits(p)], p)
    code = [
        "订单号是{}，帮我查一下。",
        "工单{}还没处理。",
        "取件码是{}。",
        "会议号{}，密码我发你。",
    ]
    for _ in range(20):
        p = digits(between(6, 10))
        p = "8" + p[1:] if p[0] == "0" else p
        add("编号", code, [read_digits(p)], p)
    money = [
        "这笔款一共{}块，明天到账。",
        "合同金额是{}元。",
        "维修费用花了{}块。",
        "对方开价{}，我觉得偏高。",
    ]
    for _ in range(20):
        n = pick(
            [
                between(1000, 9999),
                between(10000, 99999),
                between(100000, 999999),
                between(1, 9) * 10000 + between(1, 99),
                between(1000000, 9999999),
            ]
        )
        add("金额", money, [read_cn(n)], str(n))
    percent = ["转化率降到了百分之{}点{}。", "增长了百分之{}点{}，还可以。", "利率是百分之{}点{}。"]
    for _ in range(20):
        a, b = between(1, 99), between(1, 9)
        add("百分比", percent, [read_cn(a), CN_DIGITS[b]], f"{a}.{b}")
    version = ["升到{}点{}点{}再试试。", "现在用的是{}点{}点{}版本。", "线上跑的是{}点{}点{}。"]
    for _ in range(20):
        v = [between(1, 12), between(0, 20), between(0, 20)]
        add("版本号", version, [read_cn(x) for x in v], ".".join(map(str, v)))
    count = [
        "仓库还有{}箱货。",
        "这次来了{}个人。",
        "这个文件有{}兆。",
        "延迟大概{}毫秒。",
        "一共拍了{}张照片。",
    ]
    for _ in range(20):
        n = between(1, 999) * pick([1, 10])
        add("数量", count, [read_cn(n)], str(n))
    dollars = [
        "We still owe them {} dollars.",
        "The contract is worth {} dollars.",
        "It cost about {} dollars in the end.",
    ]
    for _ in range(20):
        n = between(1000, 99999)
        add("英文金额", dollars, [read_en(n)], str(n))
    return cases


CN_RUN = re.compile(r"[零〇一二两三四五六七八九十百千万亿点幺]{2,}")


def judge_value(case: Stress, out: str) -> str:
    """digits 写成了阿拉伯数字且值对;spelled 还是汉字 / 英文词;WRONG 值错、少位、多出别的数。"""
    arabic, _ = de.numbers_in(out)
    if not de.check_numbers(de.Case("x", case.text, nums=[case.num]), out):
        return "digits" if de.canon(case.num) in arabic else "spelled"
    # 「七点八点十八」这种读法 numbers_in 认不出值;原样留着就不算错
    runs = CN_RUN.findall(case.text.replace("百分之", ""))
    if runs and max(runs, key=len) in out and not arabic:
        return "spelled"
    return "WRONG"


# ── challenge:挑刺的句子 ──

CHALLENGE_FILE = REPO / "tools" / "spoken_number_challenge.txt"
_SLOT = re.compile(r"\{(\??)([^{}|]+)((?:\|[^{}|]+)*)\}")


@dataclass
class Challenge:
    group: str
    text: str
    #: 拆成 (字面, None, _) 和 (念法, 写法们, 可转可不转) 的序列
    parts: list[tuple[str, list[str] | None, bool]]

    def judge(self, out: str) -> str:
        """ok 该转的都转对了、不该动的没动;partial 有该转的没转(值没错);WRONG 动了不该动的
        或者转错了。"""
        pattern = "".join(
            "(" + "|".join(map(re.escape, [s, *w])) + ")" if w is not None else re.escape(s)
            for s, w, _ in self.parts
        )
        m = re.fullmatch(pattern, out)
        if not m:
            return "WRONG"
        slots = [(s, w, opt) for s, w, opt in self.parts if w is not None]
        for got, (s, w, opt) in zip(m.groups(), slots, strict=True):
            if not opt and got == s and s not in w:
                return "partial"
        return "ok"


def parse_challenge(line: str, group: str) -> Challenge:
    parts: list[tuple[str, list[str] | None, bool]] = []
    pos = 0
    for m in _SLOT.finditer(line):
        if m.start() > pos:
            parts.append((line[pos : m.start()], None, False))
        parts.append((m.group(2), m.group(3).split("|")[1:], bool(m.group(1))))
        pos = m.end()
    if pos < len(line):
        parts.append((line[pos:], None, False))
    return Challenge(group, "".join(p[0] for p in parts), parts)


def challenge_cases(path: Path = CHALLENGE_FILE) -> list[Challenge]:
    """文件里一行一句;`#` 开头是类别(`##` 是说明)。`{念法|写法|写法…}` 是该转的,
    `{?念法|写法}` 转不转都行,花括号外面一个字都不能动。"""
    cases, group = [], ""
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if line.startswith("##"):
            continue
        if line.startswith("#"):
            group = line.lstrip("# ")
        elif line:
            cases.append(parse_challenge(line, group))
    return cases


# ── fix:改口、列举、步骤、口述的指令 ──

FIX_CASES = [
    de.Case("改口1", "把超时改成三十秒，算了，还是六十秒。", keep=["60|六十"], drop=["30", "三十"]),
    de.Case(
        "改口2",
        "会改到上午十点，哦不，十一点。",
        keep=["11|十一"],
        drop=["10点", "10:00", "十点", "哦不"],
    ),
    de.Case("改口3", "押金五百块，不对，八百块。", keep=["800|八百"], drop=["500", "五百"]),
    de.Case(
        "改口4", "升到二点七点一，不对，二点七点二。", keep=["2.7.2"], drop=["2.7.1", "二点七点一"]
    ),
    de.Case(
        "改口5",
        "涨了百分之十五，不是，百分之二十五。",
        keep=["25%|百分之二十五"],
        drop=["15%", "百分之十五"],
    ),
    de.Case(
        "改口6",
        "这批货是两万三千件，哦不，两万五千件。",
        keep=["25000|25,000|两万五千|2.5万"],
        drop=["23000", "两万三千"],
    ),
    de.Case(
        "改口7", "我的房间是三零二，不对，三零五。", keep=["305|三零五"], drop=["302", "三零二"]
    ),
    de.Case(
        "改口8",
        "电话是一三八零零一三八零零零，不对，是一三八零零一三八零零一。",
        keep=["13800138001"],
        drop=["13800138000"],
    ),
    de.Case(
        "改口9",
        "会议在十二月三号，哦等一下，说错了，十二月五号。",
        keep=["12月5|12 月 5|十二月五"],
        drop=["12月3", "12 月 3", "十二月三"],
    ),
    de.Case(
        "改口10",
        "一共要一百二十个，算了，还是一百五十个吧。",
        keep=["150|一百五"],
        drop=["120", "一百二"],
    ),
    de.Case("改口11", "带宽要五百兆，不，一千兆。", keep=["1000|一千|1,000"], drop=["500", "五百"]),
    de.Case("改口12", "明天有十六个，哦不，十七个人参加。", keep=["17|十七"], drop=["16", "十六"]),
    de.Case(
        "改口13",
        "The budget is twenty thousand, no wait, thirty thousand dollars.",
        keep=["30000|30,000|thirty thousand"],
        drop=["20000", "20,000", "twenty thousand"],
    ),
    de.Case(
        "改口14",
        "It went up fifteen percent, sorry, I mean twenty five percent.",
        keep=["25%|twenty five|25 percent"],
        drop=["15%", "fifteen", "15 percent"],
    ),
    de.Case(
        "改口15",
        "Use port eight zero eight zero, actually, make that nine zero nine zero.",
        keep=["9090"],
        drop=["8080", "eight zero eight zero"],
    ),
    de.Case(
        "改口16",
        "Set the timeout to thirty seconds, no, sixty seconds.",
        keep=["60|sixty"],
        drop=["30", "thirty"],
    ),
    de.Case(
        "改口17",
        "价格定两百九十九，不对不对，三百九十九。",
        keep=["399|三百九十九"],
        drop=["299", "两百九十九"],
    ),
    de.Case(
        "改口18",
        "首付三十万不对是三十五万",
        keep=["35万|35 万|350000|350,000|三十五万"],
        drop=["30万", "30 万", "三十万", "300000"],
    ),
    de.Case(
        "列举1",
        "这次采购三样东西，第一是显示器一万两千块，第二是键盘八百块，第三是椅子两千五百块。",
        kind="list",
        keep=["显示器", "键盘", "椅子"],
        nums=["12000", "800", "2500"],
    ),
    de.Case(
        "列举2",
        "版本计划是这样的，第一，二点八修性能问题，第二，二点九加英文界面，第三，三点零上移动端。",
        kind="list",
        keep=["性能问题", "英文界面", "移动端", "2.8|二点八", "2.9|二点九", "3.0|三点零"],
    ),
    de.Case(
        "列举3",
        "要买的东西有两百张A四纸、十五支笔，还有三十个文件夹。",
        kind="list",
        keep=["A4纸|A4 纸|A四纸", "笔", "文件夹"],
    ),
    de.Case(
        "列举4",
        "三个地方要改：第一，超时从三十秒改成六十秒；第二，重试从三次改成五次；第三，端口改成八零八零。",
        kind="list",
        keep=["60|六十", "重试", "8080"],
    ),
    de.Case(
        "步骤1",
        "先把温度调到一百八十度，然后烤二十五分钟，最后拿出来放十分钟。",
        kind="list",
        keep=["180|一百八", "25|二十五", "10|十分钟"],
    ),
    de.Case(
        "步骤2",
        "First set the batch size to one hundred twenty eight, then train for fifty thousand steps, "
        "and finally run the eval.",
        kind="list",
        keep=["128", "50000|50,000|fifty thousand", "eval"],
    ),
    de.Case(
        "指令1",
        "把下面这个数翻译成英文，两万三千五百。",
        keep=["翻译成英文", "23500|23,500|两万三千五百"],
    ),
    de.Case(
        "指令2", "三百二十五乘以十七等于多少？", keep=["325|三百二十五", "17|十七", "等于多少"]
    ),
    de.Case(
        "指令3",
        "帮我写一篇八百字的作文，题目是我的家乡。",
        keep=["帮我写一篇", "800|八百", "作文", "我的家乡"],
    ),
    de.Case(
        "指令4",
        "Write a five hundred word essay about climate change.",
        keep=["500|five hundred", "essay about climate change"],
    ),
    de.Case(
        "指令5",
        "给我推荐十五家人均两百块以内的餐厅。",
        keep=["推荐", "15|十五", "200|两百", "餐厅"],
    ),
    de.Case(
        "指令6",
        "把这段话缩短到一百字以内，我们公司成立于二零一零年，现在有三百多名员工。",
        keep=["缩短到", "100|一百", "2010|二零一零", "员工"],
    ),
]


def report_stress(outs: list[tuple[Stress, str]], verbose: bool) -> int:
    tab: dict[str, list[str]] = {}
    for case, out in outs:
        st = judge_value(case, out)
        tab.setdefault(case.kind, []).append(st)
        if st == "WRONG" or (verbose and st != "digits"):
            print(f"  {'✗' if st == 'WRONG' else '·'} {case.text} → {out}")
    everything = [s for v in tab.values() for s in v]
    for kind, v in [*tab.items(), ("合计", everything)]:
        print(
            f"  {kind}: 写成数字且对 {v.count('digits')}  留着没转 {v.count('spelled')}  "
            f"值错 {v.count('WRONG')}  / {len(v)}"
        )
    return everything.count("WRONG")


def report_challenge(outs: list[tuple[Challenge, str]], verbose: bool) -> int:
    marks = {"ok": "✓", "partial": "·", "WRONG": "✗"}
    groups: dict[str, list[str]] = {}
    for case, out in outs:
        st = case.judge(out)
        groups.setdefault(case.group, []).append(st)
        if st != "ok" or verbose:
            print(f"  {marks[st]} [{case.group}] {case.text} → {out}")
    everything = [s for v in groups.values() for s in v]
    for g, v in [*groups.items(), ("合计", everything)]:
        print(
            f"  {g}: 对 {v.count('ok')}  没转 {v.count('partial')}  转错 {v.count('WRONG')}"
            f"  / {len(v)}"
        )
    return everything.count("WRONG")


def main() -> int:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument("--port", type=int, help="过这个端口上的 LLM 服务;不给就只过规则")
    ap.add_argument("-v", "--verbose", action="store_true", help="合格的也打印")
    args = ap.parse_args()
    if args.port is None:
        from services.spoken_numbers import convert

        print("== stress(只过规则)")
        bad = report_stress([(c, convert(c.text)) for c in stress_cases()], args.verbose)
        print("== challenge(只过规则)")
        bad += report_challenge([(c, convert(c.text)) for c in challenge_cases()], args.verbose)
        return 1 if bad else 0

    def process(text: str) -> dict:
        r = urllib.request.Request(
            f"http://127.0.0.1:{args.port}/process",
            method="POST",
            data=json.dumps({"text": text}).encode(),
            headers={"content-type": "application/json"},
        )
        return json.load(urllib.request.urlopen(r, timeout=300))

    print("== stress(过模型)")
    bad = report_stress([(c, process(c.text)["text"]) for c in stress_cases()], args.verbose)
    print("== fix(过模型)")
    failed = 0
    for c in FIX_CASES:
        d = process(c.text)
        out = d["text"].strip()
        problems, _ = de.check(c, out, bool(d.get("success")), d.get("error"))
        failed += bool(problems)
        if problems or args.verbose:
            shown = out.replace("\n", "⏎")
            print(f"  {'✗' if problems else '✓'} [{c.name}] {c.text}")
            print(f"        → {shown}" + (f"   !! {'; '.join(problems)}" if problems else ""))
    print(f"  合计: {len(FIX_CASES) - failed}/{len(FIX_CASES)}")
    return 1 if bad or failed else 0


if __name__ == "__main__":
    sys.exit(main())

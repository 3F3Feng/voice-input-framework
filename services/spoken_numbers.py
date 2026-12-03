"""把念出来的数字写成阿拉伯数字,在交给 LLM 整理之前做。

识别模型(Qwen3-ASR)输出的数字是汉字:「三万五千块」「一三八零零一三八零零零」「二点七点二」。
让 LLM 顺手转,小模型多半不转(E2B),大一点的偶尔**悄悄改错值**(E4B 在 140 句数字压力测试上
错 20 句)。转数字是有确定答案的事,用规则做。

**原则:只转有把握的,拿不准就不转。** 不转最多是没整理(后面的 LLM 还会再看一眼),转错一个数
用户很难发现。所以每一条都宁可漏:

转的:

- 百分比(百分之九十八点五 → 98.5%)、金额和别的带 百 / 千 / 万 / 亿 的数(两万三千五百块 →
  23500块,三千五 → 3500,三千五百万 → 3500万,一点二亿 → 1.2亿);
- 十一到九十九,后面跟着单位或量词(二十五个、四十二公里、六十四G),或者前面是「设成 / 改成 /
  等于」这类词;
- 小数和版本号(零点七 → 0.7,二点七点二 → 2.7.2),念出来的 IP 地址;
- 一位一位念的长数字:手机号、座机、编号、端口、门牌、年份(二零二六年)、型号(RTX四零九零);
- 写全了的日期(二零二六年十月十二号、十月一号到七号、十二月份);
- 带「上午 / 下午 / 晚上…」的,或者说到了几分的钟点(下午三点 → 下午3点,十点四十五 → 10点45);
- 一到十,只在后面是钱或者度量单位时(五块钱、两T、三公里);
- 英文的 twenty three thousand、ninety eight point five percent、two point three million、
  a hundred and fifty、five five five zero one four seven、nineteen ninety eight。

不转的:

- 「一个」「三件事」「两个人」:一到十跟着普通量词;
- 词和成语:万一、十分、一点、七上八下、三番五次、不管三七二十一、二百五、十万八千里;
- 约数:三五个、十来个、两三天、二十多、三十几、七八百、百八十、几百、上千;
- 「第一 / 第二」「一、二、三」(后面 LLM 排列表要靠它们)、周一、初三、三点意见;
- 人名地名书名:张三、三里屯、五道口、八百伴、《》里面的、十年、五月天;
- 分数(三分之二、千分之三)、单独的「十一」「三十」(节日、年纪)、一点半这种没有上下文的钟点;
- 读法本身有歧义的:「三到五百块」「五到十万」(单位是不是共用)、「一千八十」、two thirty;
- 已经写着阿拉伯数字的旁边(3万五千)。

书面上写成什么样:照着说的结构写,不换说法——「块」不改成「元」,「三千五百万」是 3500万 而不是
35000000(位数越多 LLM 抄错的机会越大),十万以内写全(两万三 → 23000),不加千分位逗号,
percent 写成 %(和默认提示词的要求一致),别的英文单位原样。

这里是纯函数,不依赖模型和第三方库。没有用现成的:WeTextProcessing 靠 pynini / OpenFst,Windows 上它
自己的 README 让先用 conda 装 pynini;cn2an 的整句转换标着「试验性」,没说怎么处理成语和约数;
CapsWriter-Offline 的会把约数写成区间(「十五六个」→「15~16个」)。这里要的是只转有把握的。

放在哪一步见 services/llm_server.py 的 `LLMEngine._generate`。
"""

from __future__ import annotations

import os
import re
from collections.abc import Iterable
from dataclasses import dataclass
from decimal import Decimal

# ════════════════════════════ 中文:数的读法 ════════════════════════════

DIGIT = {c: i for i, c in enumerate("零一二三四五六七八九")} | {"〇": 0, "两": 2, "幺": 1}
UNIT = {"十": 10, "百": 100, "千": 1000}
WAN, YI = 10**4, 10**8

_D = "零〇一二两三四五六七八九"
#: 数里会出现的字。「点」既是小数点也是钟点,「两」既是 2 也是市两,后面再分。
_NUM = _D + "幺十百千万亿"

_PLAIN = re.compile(f"[{_D}幺]+")
_DIGITS_ONLY = re.compile("[零〇一二三四五六七八九幺]+")


def _section(s: str) -> tuple[int, bool] | None:
    """一万以内的数:(值, 末尾省了单位没有)。「三千五」是 (3500, True)。不合读法的是 None。"""
    total, last, zero, omitted, i = 0, WAN, False, False, 0
    while i < len(s):
        c = s[i]
        if c in "零〇":
            if zero or i == 0 or i == len(s) - 1:
                return None
            zero = True
            i += 1
            continue
        if c == "十":  # 「十五」「一百十五」前面可以没有「一」
            if not (i == 0 or (last == 100 and not zero)):
                return None
            digit, unit = 1, 10
        elif c in DIGIT and c != "幺":
            digit = DIGIT[c]
            if i + 1 < len(s) and s[i + 1] in UNIT:
                i += 1
                unit = UNIT[s[i]]
                if c == "两" and unit == 10:  # 没有「两十」
                    return None
            elif i != len(s) - 1:
                return None
            elif zero or last == 10 or total == 0:
                if c == "两" and total:  # 「五十两」的两是市两
                    return None
                unit = 1
            elif c == "两":
                return None
            else:
                unit, omitted = last // 10, True
        else:
            return None
        if unit >= last:
            return None
        if zero and last != WAN and unit * 10 >= last:  # 「一百零五十」
            return None
        if not zero and unit * 10 < last and last != WAN:  # 「一千八十」:少了零,可能是漏识别
            return None
        total += digit * unit
        last, zero = unit, False
        i += 1
    return total, omitted


def _under_yi(s: str) -> tuple[int, bool] | None:
    """一亿以内的数。"""
    if "万" not in s:
        return _section(s)
    head, _, rest = s.partition("万")
    if "万" in rest or not head:
        return None
    h = _section(head)
    if h is None or h[1]:
        return None
    total = h[0] * WAN
    if not rest:
        return total, False
    if len(rest) == 1:  # 「两万三」
        return (total + DIGIT[rest] * 1000, True) if rest in "一二三四五六七八九" else None
    zero = rest[0] in "零〇"
    r = _section(rest[1:] if zero else rest)
    if r is None:
        return None
    if zero:
        if r[1] or (r[0] >= 1000 and h[0] % 10):  # 「十万零五千」可以,「三万零五千」不合读法
            return None
    elif r[0] < 1000:  # 「一万五百」「一万五十」:少了零
        return None
    return total + r[0], r[1]


def parse_int(s: str) -> tuple[int, bool] | None:
    """带单位读的整数:(值, 末尾省了单位没有)。读法不合规矩的一律 None,不猜。"""
    if s in ("零", "〇"):
        return 0, False
    if not s or s[0] in "零〇百千万亿幺":
        return None
    if "亿" not in s:
        return _under_yi(s)
    head, _, rest = s.partition("亿")
    if "亿" in rest:
        return None
    h = _under_yi(head)
    if h is None or h[1] or not h[0]:
        return None
    total = h[0] * YI
    if not rest:
        return total, False
    if len(rest) == 1:  # 「一亿五」
        return (total + DIGIT[rest] * YI // 10, True) if rest in "一二三四五六七八九" else None
    zero = rest[0] in "零〇"
    r = _under_yi(rest[1:] if zero else rest)
    if r is None or (zero and r[1]) or (not zero and r[0] < YI // 10):
        return None
    return total + r[0], r[1]


def read_digits(s: str) -> str:
    """一位一位念的。"""
    return "".join(str(DIGIT[c]) for c in s)


def format_int(v: int) -> str:
    """十万以上的整万、整亿写成「35万」「3.2亿」,其余写全。"""
    if v >= YI and v % WAN == 0:
        return f"{(Decimal(v) / YI).normalize():f}亿"
    if v >= 10 * WAN and v % WAN == 0:
        return f"{v // WAN}万"
    return str(v)


# ════════════════════════════ 中文:上下文 ════════════════════════════

_END = r"(?:$|[\s,.;:!?，。；：！？、…）)」』”\"】])"
_START = re.compile(r"(?:^|[\s,.;:!?，。；：！？、…（(「『“\"【])$")

#: 带数字的词、成语、书名、地名里,下面的规则会误伤的那些。碰到就整段不动。
_FIXED = re.compile(
    "|".join(
        [
            # 成语、固定说法
            "十万火急",
            "十万八千里",
            "十万个为什么",
            "说一千道一万",
            "一千道一万",
            "二百五(?![十块元个])",
            "三百六十行(?!代码)",
            "三十六行(?!代码)",
            "七十二行(?!代码)",
            "五十步笑百步",
            "三十年河[东西]",
            "十年(?:树木|寒窗|磨一剑|如一日)",
            "十八层地狱",
            "十八般",
            "(?:上下)?五千年",
            "一万年太久",
            "弱水三千|桃李三千",
            "三千(?:尺|丈|世界|佳丽|烦恼|弟子|宠爱|青丝)|后宫三千",
            "[三八]千里|[三九]万里",
            "十二分的",
            "十五个吊桶",
            "八百(?:遍|回|个心眼)",
            "一百二十个(?:不|放心|小心)|一百二十分",
            "一百(?:零|单)八(?:将|条?好汉)",
            "三十六天罡",
            "(?:十[一二三四五六七八九]|二十)届(?:[一二三四五六七]中|中央)",
            "八百里(?:加急|秦川|洞庭)",
            "[一二两三四五六七八九]万五千里长征",
            "四万万",
            # 书名、歌名、地名、商号
            "一千零一夜",
            "[唐宋元]?[诗词曲]?三百首",
            "一百零一次求婚",
            "七十二家房客",
            "五十度灰",
            "五百罗汉",
            "八百标兵",
            "八百壮士",
            "八百伴",
            "[东西]四十",
            "八十天环游",
            "十万大山",
            "九百九十九朵玫瑰",
            "一百万个可能",
            "一万个理由",
            "一千个伤心的理由",
        ]
    )
)
_BOOK = re.compile(r"《[^》\n]{0,40}》|〈[^〉\n]{0,40}〉")

#: 十以上的数后面跟着这些才转。
_MEASURE = (
    "个|位|名|人|口|件|台|套|张|本|页|条|次|遍|趟|天|日|年|岁|周|世纪|季度|小时|钟头|分钟|分|秒|毫秒|"
    "微秒|纳秒|米|公里|里地|厘米|毫米|千米|海里|英里|英尺|英寸|寸|尺|斤|公斤|千克|克|毫克|吨|磅|升|"
    "毫升|平|亩|公顷|度|摄氏度|层|楼|号|栋|幢|单元|室|座|间|块|元|美元|美金|欧元|英镑|日元|港币|港元|"
    "人民币|刀|毛|角|倍|折|核|线程|兆|箱|包|袋|瓶|盒|杯|碗|份|组|队|班|户|家|辆|部|只|头|匹|棵|根|支|枝|"
    "双|对|副|封|篇|首|句|字|行|列|排|项|款|种|类|门|节|课|集|期|届|级|步|圈|场|局|盘|轮|批|车|船|桶|罐|桌|"
    "席|票|单|笔|股|帧|像素|字节|比特|伏|瓦|安|赫兹|分贝|百分点"
)
_MEASURE_RE = re.compile(f"(?:{_MEASURE})")
#: 度量单位:一到十跟着它们也转(「一」除外,「最后一公里」)。
_PHYSICAL_RE = re.compile(
    "(?:公里|千米|厘米|毫米|米(?![八七六五九一二三四])|公斤|千克|毫克|毫升|摄氏度|毫秒|微秒|英寸|英里|"
    "兆(?!头)|美元|美金|欧元|英镑|日元|港币|港元|平米|平方米)"
)
#: 紧跟着的英文单位:六十四G、两T、四K、五十ms
_LATIN_UNIT = re.compile(
    r"(?:[GTMK](?:B|iB|bps)?|[kmgtKMGT]b|k[mgWw]|[cmn]m|[mnu]s|s|[GMk]?Hz|fps|FPS|dB|px|[kMG]?W|mAh)(?![A-Za-z])"
)
#: 小数后面跟着这些就不会是「几点」了
_DECIMAL_UNIT = re.compile(
    "(?:个(?:亿|月|小时|点|百分点)|[万亿倍米斤克吨升寸元块兆折平刀]|公里|公斤|千[克米瓦卡]|厘米|毫米|毫克|"
    "毫升|毫秒|微秒|秒(?!钟)|度|英寸|英里|小时|百分点|年|天|版|版本|级|美元|美金|欧元|英镑|日元|港币|人民币)"
)
#: 小数后面是这些字时,最后那个数字不会和它们连成一个词
_DECIMAL_NEXT = re.compile(
    "(?:的|了|吧|呢|啊|吗|嘛|左右|上下|以上|以下|以内|以外|之间|和|与|跟|或|还是|不对|不是|哦不|啊不|算了)"
)
#: 前面是这些词时,后面的小数 / 十几就是在给一个量赋值
_SETTER = re.compile(
    r"(?:设成|设为|设到|设置成|设置为|设置到|改成|改为|调成|调到|调为|换成|定为|定成|等于|版本|版本号|"
    r"版本号?是|取|设|升到|升级到|降到|涨到|提到|提高到|加到|减到|缩到)\s*$"
)
#: 「一点五」前面要是这些(「快一点五个人」的一点是「一些」)
_ONE_POINT_BEFORE = re.compile(
    r"(?:[是为成到约概了达近超按共的占涨降增缩减乘以]|版本号?|[A-Za-z]\s?)$"
)
_ADJ_BEFORE = re.compile(
    "[快慢早晚多少好差大小高低长短远近轻重松紧便宜贵冷热亮暗强弱软硬难易粗细深浅宽窄厚薄再先往靠提留"
    "瘦胖稍]$"
)
#: 最后那个数字可能和后面的字连成一个词:三点|一起走、五点|五道口、两点|三里屯、八点|三号会议室
_BINDS = re.compile(
    f"(?:{_MEASURE}|里|道|起|些|样|般|共|定|直|切|边|旦|会|下|刻|点|钟|半|过|到|开|来|月|屯|口|街)"
)
_TIME_BEFORE = re.compile(
    "(?:上午|下午|早上|早晨|清晨|晚上|中午|傍晚|凌晨|半夜|夜里|[今明昨后当]晚|[今明]早|[今明昨后前]天|"
    r"(?:周|星期|礼拜)[一二三四五六日天]|[号日]|每天|点|at|by|until|till)\s*$",
    re.IGNORECASE,
)
_DAYPART = "上午|下午|早上|早晨|清晨|晚上|中午|傍晚|凌晨|半夜|夜里|今晚|明晚|昨晚|当晚|今早|明早"
_WEEK_BEFORE = re.compile("(?:周|星期|礼拜)$")
#: 数的第一个字其实是前面那个词的:统|一百分、张三|十岁;或者整个是人名(钱三百)
_SURNAME = (
    "赵钱孙李周吴郑王冯陈褚卫蒋沈韩杨朱秦许何吕施张孔曹严魏陶姜谢邹章苏潘葛范彭鲁韦马俞任袁柳唐罗薛"
)
_JOINS_LEFT = re.compile(
    rf"[统唯同单逐之专划归合如]\|一[百千万亿]|[老阿]\|.?十"
    rf"|(?:^|[\s，。、！？和跟叫找给与是])[张李王赵]\|[三四五六]十"
    rf"|(?:^|[\s，。、！？])[{_SURNAME}]\|[一二三四五六七八九][百千万]$"
)
#: 约数:「二十多」「三百余」「三十几」「二十来个」「百把块」
_APPROX_AFTER = re.compile(
    "(?:多|余|几|好几|来[个天块人年岁次分页斤里米公点万千百亿号件本台位张]|把[块个人])"
)
_MONEY_BEFORE = re.compile(
    "(?:[收付花卖要价费交给涨降省赚挣每减送补退转找加出值欠赔借还]|便宜|押金|定金|最[低高少多]|优惠|单价|成本|了)$"
)
#: 逐位念的数字前面(同一句里、不超过这么远)有这些词,就当编号
_CODE_WORD = re.compile(
    "号|电话|手机|座机|热线|微信|QQ|qq|订单|工单|运单|码|口令|端口|房间|分机|邮编|车牌|航班|车次|[打拨]给?$|"
    r"(?<![A-Za-z])(?:port|code|pin|id|ip)(?![A-Za-z])",
    re.IGNORECASE,
)
_STRONG_CODE = re.compile("密码|验证码|口令|手机|电话|号码|尾号|账号|卡号|单号|编号|取件码")
_NOT_AFTER_CODE = re.compile(f"(?:后|年代|个|位|名|人|件|天|月|点|次|遍|句|岁|种|级|[{_NUM}])")


@dataclass
class _Run:
    start: int
    end: int
    raw: str
    pct: bool
    body: str
    #: 转成什么;None 是怎么都不转
    out: str | None = None
    #: 有没有把握。没有的等别的线索(区间的另一头、同样的念法在别处转了)
    sure: bool = False
    value: int | None = None
    kind: str = ""


_RUN = re.compile(f"(百分之)?([{_NUM}点]+)")


def _around(text: str, start: int, end: int) -> tuple[str, str]:
    """前后各一小段:下面的判断用不着更远的,文字很长时也不必每个数都从头找。"""
    return text[max(0, start - 80) : start], text[end : end + 80]


def _decide(r: _Run, text: str) -> None:
    """填 r.out / r.sure。"""
    body = r.body
    pre, post = _around(text, r.start, r.end)
    if pre[-1:].isdigit() or post[:1].isdigit():  # 已经有阿拉伯数字挨着
        return
    if body.startswith("点"):
        # 「地点三零二」「晚点二十分钟」的点是前面那个词的;「v2点七」的不能动
        if r.pct or (pre[-1:].isascii() and pre[-1:].isalnum()):
            return
        body = body.lstrip("点")
        if not body or "点" in body:
            return
        r.start = r.end - len(body)
        pre, _ = _around(text, r.start, r.end)
        r.raw = r.body = body
    if body.endswith("点"):  # 钟点在 _clocks 里另外认;「三千点」「涨了五十点」不是钟点
        v = parse_int(body[:-1])
        if r.pct or v is None or v[0] <= 24 or pre.endswith(("第", "几")):
            return
        body, post = body[:-1], "点" + post
        r.end -= 1
        r.raw = r.body = body
    if body.endswith("千") and post[:1] in ("克", "米", "瓦", "卡") and "点" in body:
        body, post = body[:-1], "千" + post  # 一点五千克
        r.end -= 1
    if pre.endswith(("第", "几", "分之")) or post.startswith("分之"):
        return
    if not r.pct and _JOINS_LEFT.search(pre + "|" + body) and not re.match("[块元人个]", post):
        return
    if _WEEK_BEFORE.search(pre):  # 「周三百货大楼」「星期二十点」
        return
    parts = body.split("点")
    if not all(parts):
        return
    approx = _APPROX_AFTER.match(post) is not None
    if r.pct:
        _percent(r, parts, post, approx)
    elif len(parts) >= 3:
        _version(r, parts, pre, post)
    elif len(parts) == 2:
        _decimal(r, parts[0], parts[1], pre, post, approx)
    elif _PLAIN.fullmatch(body):
        if len(body) == 1:
            _single(r, body, pre, post, approx)
        else:
            _digit_string(r, body, pre, post)
    else:
        _integer(r, body, pre, post, approx)


def _percent(r: _Run, parts: list[str], post: str, approx: bool) -> None:
    whole = parse_int(parts[0])
    if whole is None or whole[1] or approx or len(parts) > 2 or post.startswith("个"):
        return
    frac = ""
    if len(parts) == 2:
        if not _DIGITS_ONLY.fullmatch(parts[1]):
            return
        frac = "." + read_digits(parts[1])
    r.out, r.sure, r.value, r.kind = f"{whole[0]}{frac}%", True, whole[0], "pct"


def _version(r: _Run, parts: list[str], pre: str, post: str) -> None:
    """二点七点二、十点八点四、一九二点一六八点一点一"""
    if _TIME_BEFORE.search(pre) or _ADJ_BEFORE.search(pre):
        return
    if re.match("[钟半刻分]", post) or (_BINDS.match(post) and not _DECIMAL_UNIT.match(post)):
        return
    out = []
    for p in parts:
        if _DIGITS_ONLY.fullmatch(p) and (len(p) == 1 or len(p) <= 4):
            out.append(read_digits(p))
        else:
            v = parse_int(p)
            if v is None or v[1] or v[0] > 999 or p == "两":
                return
            out.append(str(v[0]))
    r.out, r.sure, r.kind = ".".join(out), True, "version"


def _decimal(r: _Run, whole: str, frac: str, pre: str, post: str, approx: bool) -> None:
    scale = ""
    if len(frac) > 1 and frac[-1] in "万亿":
        frac, scale = frac[:-1], frac[-1]
    if not _DIGITS_ONLY.fullmatch(frac) or "幺" in frac:
        return
    w = parse_int(whole)
    if w is None or w[1] or whole == "两" and not (scale or _DECIMAL_UNIT.match(post)):
        return
    if _TIME_BEFORE.search(pre) or approx:
        return
    r.kind, r.out = "decimal", f"{w[0]}.{read_digits(frac)}{scale}"
    unit = bool(scale) or _DECIMAL_UNIT.match(post) or _LATIN_UNIT.match(post)
    hour = 1 <= w[0] <= 24
    if post.startswith("分") and hour:  # 三点五分
        r.out = None
        return
    if w[0] == 1 and len(whole) == 1:
        # 「快一点五个人」「差一点两倍」的一点是「一些」
        if _ADJ_BEFORE.search(pre):
            r.out = None
            return
        known = _START.search(pre) or _ONE_POINT_BEFORE.search(pre) or unit
        if not known and (not re.match(_END, post) or re.search("[有说这那讲提]$", pre)):
            return
    if unit or (not hour and re.match("分(?:" + _END + "|[的以])", post)):
        r.sure = True
        return
    if re.match(_END, post):
        # 「八点三零」「八点零五」没有别的线索时多半是钟点
        looks_clock = hour and len(frac) == 2 and (frac[0] in "零〇" or frac[1] in "零〇")
        r.sure = not looks_clock or bool(_SETTER.search(pre))
        return
    if len(frac) == 1 and hour and _BINDS.match(post):
        r.out = None
        return
    if frac == "一" and hour:
        # 「八点一开门就去」「三点一过」:一 + 动词
        r.sure = bool(re.match("(?:的|左右|以[上下]|和|还是|不对|不是|哦不)", post))
        if not r.sure:
            r.out = None
        return
    if not hour:
        r.sure = not _BINDS.match(post)
        return
    r.sure = bool(
        _DECIMAL_NEXT.match(post) or _SETTER.search(pre) or re.match(r"[A-Z]", pre[-1:] or "")
    )


def _single(r: _Run, c: str, pre: str, post: str, approx: bool) -> None:
    """一到九:只有后面是钱、度量单位才转。"""
    if approx or c in "零〇幺":
        return
    v = DIGIT[c]
    r.value, r.out, r.kind = v, str(v), "single"
    if _LATIN_UNIT.match(post):
        r.sure = not re.search("[A-Za-z]$", pre)
    elif post.startswith("块钱"):
        r.sure = True
    elif c != "一":
        r.sure = _small_unit(pre, post)


def _small_unit(pre: str, post: str) -> bool:
    if _PHYSICAL_RE.match(post):
        return True
    if re.match("元" + _END, post) or post.startswith("元钱"):
        return True
    return bool(re.match("块" + _END, post) and _MONEY_BEFORE.search(pre))


def _sequence(s: str) -> bool:
    """一二三四、五四三二一、一三五七、七七八八:数数、成语,不是编号。"""
    d = [DIGIT[c] for c in s]
    step = {b - a for a, b in zip(d, d[1:], strict=False)}
    if len(step) == 1 and abs(next(iter(step))) <= 2:
        return True
    return len(d) == 4 and d[0] == d[1] and d[2] == d[3]


def _digit_string(r: _Run, s: str, pre: str, post: str) -> None:
    """一位一位念的。"""
    if not _DIGITS_ONLY.fullmatch(s):  # 里面有「两」
        return
    if len(s) == 4 and post.startswith("年") and s[:2] in ("一九", "二零", "二〇", "一八", "一七"):
        r.out, r.sure, r.kind = read_digits(s), True, "year"
        return
    if pre.endswith(("初", "老")) or _NOT_AFTER_CODE.match(post) or post.startswith("年"):
        return
    clause = re.split(r"[。！？；\n]", pre)[-1][-12:]
    strong = bool(_STRONG_CODE.search(clause))
    code = strong or bool(_CODE_WORD.search(clause))
    model = bool(re.search(r"(?<![A-Za-z])[A-Z]{1,5}$", pre))  # RTX、P、H
    zero = any(c in "零〇幺" for c in s)
    if _sequence(s) and not strong and not (model and len(s) == 2 and s[0] == s[1]):
        return
    rising = all(DIGIT[a] < DIGIT[b] for a, b in zip(s, s[1:], strict=False))
    if rising and len(s) >= 3 and not (strong or code or model):  # 「三四五七八都行」
        return
    r.kind, r.out = "digits", read_digits(s)
    if len(s) == 2:
        # P九九、B二零:两位的只认大写字母后面的,而且不能像「CPU三四度」的约数
        r.sure = not _MEASURE_RE.match(post) and (
            model or (zero and bool(re.search(r"(?<![A-Za-z])[A-Z][a-z]+$", pre)))  # Mate六零
        )
        if not r.sure:
            r.out = None
        return
    if len(s) == 3:
        r.sure = zero or code or model
    elif len(s) <= 5:
        r.sure = zero or code or model or s.startswith("一九") or len(s) == 5
    else:
        r.sure = True


#: 单价后面的「一个」「一斤」
_EACH = re.compile("个|斤|天|年|张|台|套|平|晚|次|人|本|瓶|件|公斤|小时|盒|箱|份|位|月")
#: 二十五块八、三十八度五:单位后面还跟着一位
_AFTER_UNIT = re.compile(f"(块|度)([一二三四五六七八九])(?=毛|{_END}|[的了吧左买卖跌涨降到至和比])")


def _integer(r: _Run, body: str, pre: str, post: str, approx: bool) -> None:
    """带单位读的整数。"""
    if body[-1] == "一" and body[-2] not in "十零〇" and _EACH.match(post):
        body, post = body[:-1], "一" + post  # 两千八一个月、三百一晚
        r.end -= 1
        r.raw = r.body = body
        if _PLAIN.fullmatch(body):
            return
    parsed = parse_int(body)
    if parsed is None or approx:
        return
    v, omitted = parsed
    if (v == 10 and pre.endswith(("初", "数"))) or (v < 13 and pre.endswith("双")):
        return  # 初十、数十、双十一
    r.value, r.out = v, format_int(v)
    if v >= 100:
        r.kind = "large"
        if body in ("一百", "一千", "一万") and re.match("[个种次遍句年]", post):
            r.out = None  # 一百个放心、一万年:多半不是数
        elif omitted and _BINDS.match(post) and not re.match("[块元]", post):
            r.out = None  # 「一百五个」的五可能跟着后面走
        else:
            r.sure = True
    if tail := _AFTER_UNIT.match(post):
        if r.out:
            r.out += tail[1] + str(DIGIT[tail[2]])
            r.end += tail.end()
            r.sure = True
        return
    if re.match(
        f"[块度元米斤](?!一(?:{_EACH.pattern}))[{_NUM}]", post
    ):  # 一米八、三十块五的:只转一半更糟
        r.out, r.sure = None, False
        return
    if v >= 100:
        return
    r.kind = "tens"
    if v == 10:
        r.sure = bool(
            _LATIN_UNIT.match(post)
            or post.startswith("块钱")
            or _small_unit(pre, post)
            or re.match("(?:分钟|秒|小时|号[线楼])", post)
        )
        return
    if _MEASURE_RE.match(post) or _LATIN_UNIT.match(post):
        r.sure = True
    elif re.match("[A-Za-z]", post):
        r.sure = v != 11
    elif re.match("(?:以上|以下|以内|左右|之间)", post):
        r.sure = True
    elif _SETTER.search(pre) and re.match(_END, post):
        r.sure = True
    elif re.search(r"(?:^|[^A-Za-z])[A-Z][A-Za-z]+$", pre) and re.match(
        _END + "|[的和与]|系统|以[上下]", post
    ):
        r.sure = True  # iPhone十五、Windows十一


#: 两个数之间隔着这些时,要么都转要么都不转
_LINK = re.compile("到|至|比|乘以|乘|除以|加上|加|减去|减|~")
#: 隔着这些的,一个转了另一个(十一到九十九)也转:「三十、五十、一百」「三十，不对，五十个」
_TOGETHER = re.compile(
    "[、和或跟与]|还是|(?:加|减|涨|降|升|跌|扩|增加|减少|提高|下降|改|变)[到成至为]"
    "|[，,]?(?:不对|不是|哦不|啊不|不|算了)[，,]?(?:还是|应该是|是)?"
)
_ARITH = ("乘以", "乘", "除以", "加上", "加", "减去", "减")


def _shares_scale(a: _Run, b: _Run) -> bool:
    """「三到五百」「五到十万」:前一个数的单位是不是共用后一个的,说不准。"""
    if a.value is None or b.value is None:
        return False
    if any(c in b.body for c in "万亿"):
        return not any(c in a.body for c in "万亿") and a.value < WAN
    if "千" in b.body:
        return a.value < 100
    return "百" in b.body and a.value < 10


def _link(runs: list[_Run], text: str) -> None:
    pairs = list(zip(runs, runs[1:], strict=False))
    for a, b in pairs + pairs[::-1]:  # 来回各一遍:「三十、五十、一百」要从后往前传
        sep = text[a.end : b.start]
        if _TOGETHER.fullmatch(sep):
            for x, y in ((a, b), (b, a)):
                if x.sure and x.kind in ("tens", "large") and y.out and y.kind == "tens":
                    y.sure = y.sure or y.value != 10
            continue
        if not _LINK.fullmatch(sep):
            continue
        if sep in _ARITH:
            for x, y in ((a, b), (b, a)):
                if x.sure and y.out and y.kind in ("tens", "single"):
                    y.sure = True
            continue
        if a.kind == "single" and a.body == "一" and sep == "到" and text[: a.start][-1:] != "从":
            continue  # 「人一到三十岁」
        if a.pct != b.pct:
            # 「百分之八十到九十」后一个也是百分比;「百分之五到二十个」说不清
            a.sure = b.sure = False
            a.out = b.out = None
        elif sep != "比" and _shares_scale(a, b):
            a.out = b.out = None
            a.sure = b.sure = False
        elif a.out is None or b.out is None:
            if sep != "比":
                a.sure = b.sure = False
        elif a.sure or b.sure:
            a.sure = b.sure = True
        elif sep == "比" and {a.kind, b.kind} <= {"tens", "single"} and "tens" in (a.kind, b.kind):
            a.sure = b.sure = True


# ── 日期、钟点、分组念的电话:先整段认 ──

_M = "(?:十[一二]|[一二三四五六七八九十])"
_DAY = "(?:三十一|三十|二十[一二三四五六七八九]?|十[一二三四五六七八九]?|[一二三四五六七八九])"
_NOT_NUM = f"(?<![{_NUM}第个])"
_DATE = re.compile(
    f"{_NOT_NUM}(?:(?P<y>[一二][零〇一二三四五六七八九]{{3}})年(?P<ym>{_M})月(?!{_DAY}[号日])"
    f"|(?:(?P<y2>[一二][零〇一二三四五六七八九]{{3}})年)?(?P<m>{_M})月(?P<d>{_DAY})"
    f"(?:(?P<to>[到至])(?P<d2>{_DAY}))?(?P<u>[号日])"
    f"(?:(?P<sep>[到至和、]?|或者?|还是)(?P<d3>{_DAY})(?P<u3>[号日])(?![会线楼门柜院厅桌]))?"
    f"|(?P<mf>{_M})月份)"
)


def _small(s: str) -> str:
    p = parse_int(s)
    return str(p[0]) if p else s


def _date(m: re.Match) -> str:
    if m["mf"]:
        return f"{_small(m['mf'])}月份"
    if m["y"]:
        return f"{read_digits(m['y'])}年{_small(m['ym'])}月"
    out = f"{read_digits(m['y2'])}年" if m["y2"] else ""
    out += f"{_small(m['m'])}月{_small(m['d'])}"
    if m["d2"]:
        out += m["to"] + _small(m["d2"])
    out += m["u"]
    if m["d3"]:
        out += m["sep"] + _small(m["d3"]) + m["u3"]
    return out


_H = "(?:二十[一二三四]?|十[一二三四五六七八九]?|[一二两三四五六七八九零])"
_MIN = "(?:[二三四五]?十[一二三四五六七八九]?|零[一二三四五六七八九])"
_CLOCK = re.compile(
    f"(?P<part>(?:{_DAYPART})的?)?(?<![{_NUM}第])(?P<h>{_H})点"
    f"(?:(?P<min>{_MIN})(?P<fen>分(?![之钟]))?(?![{_NUM}点])|(?P<tail>半|整|钟|一刻|三刻)|)"
)
#: 「下午一点」后面是这些才算钟点(「下午一点都没睡」)
_ONE_OCLOCK_NEXT = re.compile(
    _END + "|[前后到至开见左来去出就才的]|之[前后]|以[前后]|左右|集合|准时|上班|下班|起床|结束|吃"
)
#: 「下午三点意见」
_POINTS_NEXT = re.compile(
    "意见|建议|要求|原因|内容|注意|问题|想法|疑问|体会|结论|理由|好处|坏处|不同|不足|收获"
)
#: 隔着这些的后一个钟点跟着前一个:「上午十点到十一点」「上午十点，哦不，十一点」
_CLOCK_LINK = re.compile(
    "[到至或和跟、]|或者|还是|[，,]?(?:不对|不是|哦不|啊不|不|算了)[，,]?(?:还是|应该是|是)?"
)


def _clocks(text: str) -> list[tuple[int, int, str]]:
    """带时段词(上午、下午…)的、说到了几分的钟点。「点」留着,只换数字。"""
    found: list[tuple[int, int, str]] = []
    last_end = -1
    for m in _CLOCK.finditer(text):
        s, e = m.start("h"), m.end()
        before, after = _around(text, m.start(), e)
        linked = last_end >= 0 and bool(_CLOCK_LINK.fullmatch(text[last_end : m.start()]))
        sure = bool(m["part"]) or linked
        if not sure and (_WEEK_BEFORE.search(before) or before.endswith(("双", "几", "点"))):
            continue
        hour = parse_int(m["h"])
        if hour is None or (m["h"] == "一" and not m["part"]):  # 早一点、一点半点
            continue
        tail = ""
        if m["min"]:
            mins = m["min"]
            if not sure:
                # 「三点十个人」的十和后面的量词是一起的;「这三点十分重要」;「八点零五」没有
                # 时段词也可能是小数
                if not m["fen"] and (_MEASURE_RE.match(after) or mins[0] == "零"):
                    continue
                if re.search("(?:[这那有说讲提列]|[以如]下)$", before):
                    continue
            if mins == "十" and m["fen"] and not _ONE_OCLOCK_NEXT.match(after):
                continue  # 「上午十点十分重要的会」
            if _SETTER.search(before) or re.search(r"[A-Za-z]$", before):
                continue  # 版本三点十二、Python三点十二
            tail = ("0" + read_digits(mins[1]) if mins[0] == "零" else _small(mins)) + (
                m["fen"] or ""
            )
        elif m["tail"]:
            if not sure and hour[0] <= 10:  # 六点半、三点整:没说上午下午,照原样
                continue
            tail = m["tail"]
        elif not sure or (after[:1] and after[:1] in _NUM) or _POINTS_NEXT.match(after):
            continue
        elif m["h"] == "一" and not _ONE_OCLOCK_NEXT.match(after):
            continue
        found.append((s, e, f"{hour[0]}点{tail}"))
        last_end = e
    return found


_GROUP = "[零〇一二三四五六七八九幺]{3,8}"
_GROUPED = re.compile(f"(?<![{_NUM}点]){_GROUP}(?:[，,、\\s-]{{1,2}}{_GROUP}){{1,2}}(?![{_NUM}点])")


def _grouped_phone(m: re.Match) -> str | None:
    """分几段念、中间被识别成逗号的电话号码。对得上号段的才合起来。"""
    groups = [read_digits(g) for g in re.findall(_GROUP, m.group())]
    sizes, whole = [len(g) for g in groups], "".join(groups)
    if len(whole) == 11 and re.match("1[3-9]", whole) and sizes in ([3, 4, 4], [3, 8], [7, 4]):
        return whole
    if groups[0].startswith("0") and len(groups[0]) in (3, 4) and sum(sizes[1:]) in (7, 8):
        return groups[0] + "-" + "".join(groups[1:])
    if groups[0] in ("400", "800") and sum(sizes[1:]) == 7:
        return "-".join(groups)
    return None


# ════════════════════════════ 英文 ════════════════════════════

EN_SMALL = {
    w: i
    for i, w in enumerate(
        "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen "
        "fifteen sixteen seventeen eighteen nineteen".split()
    )
}
EN_TENS = {
    w: i * 10
    for i, w in enumerate("twenty thirty forty fifty sixty seventy eighty ninety".split(), 2)
}
EN_SCALE = {"thousand": 10**3, "million": 10**6, "billion": 10**9}
_EN_DIGIT = {w: i for w, i in EN_SMALL.items() if i < 10} | {"oh": 0}
_EN_WORD = "|".join(
    sorted(
        [*EN_SMALL, *EN_TENS, *EN_SCALE, "hundred", "point", "and", "oh", "double", "triple"],
        key=len,
        reverse=True,
    )
)
_EN_END = r"(?![A-Za-z0-9'’])"
_EN_RUN = re.compile(
    rf"(?<![A-Za-z0-9'’-])(?:a[ ]+(?=(?:hundred|thousand|million|billion){_EN_END}))?"
    rf"(?:{_EN_WORD}){_EN_END}(?:(?:[ ]+|-)(?:{_EN_WORD}){_EN_END})*",
    re.IGNORECASE,
)
_EN_TOKEN = re.compile(rf"(?<![A-Za-z])(?:a(?=[ ])|{_EN_WORD}){_EN_END}", re.IGNORECASE)
#: 十以上的一个词(fifteen、thirty)后面是这些才转
_EN_UNIT = re.compile(
    r"[ -](?:dollars|bucks|euros|pounds|yuan|yen|rmb|milliseconds|seconds|minutes|hours|kilometers|"
    r"kilometres|miles|meters|metres|degrees|gigabytes|megabytes|terabytes|gigs|kilograms|kilos|"
    r"watts|volts|hertz|pixels|gb|mb|tb|ms|km|kg)(?![A-Za-z])",
    re.IGNORECASE,
)
_EN_MONEY = re.compile(r" (?:dollars|bucks|euros|yuan|rmb)(?![A-Za-z])", re.IGNORECASE)
_EN_PERCENT = re.compile(r"[ -](?:percent|per cent)(?![A-Za-z])", re.IGNORECASE)
#: 后面是序数、分数、「and a half」「something」时,前面这串不是完整的一个数
_EN_NOT_AFTER = re.compile(
    r"[ -]+(?:first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth|eleventh|twelfth|"
    r"\w+teenth|\w+tieth|hundredths?|thousandths?|hundreds|thousands|millions|half|halves|thirds?|"
    r"quarters?|something|some|odd|ish|and a (?:half|quarter|third)|o'clock)(?![A-Za-z])",
    re.IGNORECASE,
)
_EN_FIXED = re.compile(
    r"\b(?:twenty one pilots|one thousand and one nights|one hundred years of solitude|"
    r"one hundred and one dalmatians)\b",
    re.IGNORECASE,
)
_EN_CODE = re.compile(
    r"\b(?:number|code|pin|password|passcode|phone|call|dial|extension|ext|room|flight|port|zip|unit|"
    r"apartment|apt|suite|route|highway|area|gate|model|error|id|order|ticket|text|make that)\b[^.?!]*$",
    re.IGNORECASE,
)
_EN_YEAR_BEFORE = re.compile(
    r"\b(?:in|since|born|until|till|during|year|late|early|mid|january|february|march|april|may|"
    r"june|july|august|september|october|november|december)[ ,]*$",
    re.IGNORECASE,
)
#: 说钱的时候 nineteen ninety nine 是 19.99
_EN_PRICE_BEFORE = re.compile(
    r"\b(?:costs?|costing|price[ds]?|priced at|pay|paid|for|sells?|sold|only|just|charge[ds]?|"
    r"worth|about|around|under|over)[ ]+$|\$\s*$",
    re.IGNORECASE,
)


def _en_below_100(ws: list[str]) -> int | None:
    if len(ws) == 1:
        return EN_SMALL.get(ws[0]) or EN_TENS.get(ws[0])
    if len(ws) == 2 and ws[0] in EN_TENS and 1 <= EN_SMALL.get(ws[1], 0) <= 9:
        return EN_TENS[ws[0]] + EN_SMALL[ws[1]]
    return None


def _en_below_1000(ws: list[str]) -> int | None:
    if "hundred" not in ws:
        return _en_below_100(ws)
    i = ws.index("hundred")
    head = _en_below_100(ws[:i])
    if head is None or (head >= 10 and head % 10 == 0):  # twenty hundred
        return None
    rest = ws[i + 1 :]
    if rest[:1] == ["and"]:
        rest = rest[1:]
        if not rest:
            return None
    if not rest:
        return head * 100
    tail = _en_below_100(rest)
    return None if tail is None else head * 100 + tail


def en_int(ws: list[str]) -> int | None:
    """一个完整的整数:twenty three thousand eight hundred and five。接不上的是 None。"""
    if not ws:
        return None
    if ws == ["zero"]:
        return 0
    if ws[0] == "a":
        ws = ["one", *ws[1:]]
    total, limit = 0, 10**12
    for name in ("billion", "million", "thousand"):
        if name not in ws:
            continue
        i = ws.index(name)
        head = _en_below_1000(ws[:i])
        if not head or head >= limit:
            return None
        total += head * EN_SCALE[name]
        ws = ws[i + 1 :]
        if ws[:1] == ["and"]:
            ws = ws[1:]
            if not ws or any(w in EN_SCALE or w == "hundred" for w in ws):
                return None
        if not ws:
            return total
    if any(w in EN_SCALE for w in ws):
        return None
    rest = _en_below_1000(ws)
    return None if rest is None else total + rest


def _en_digits(ws: list[str]) -> str | None:
    """逐位念的:five five five、four oh four、double two seven one。"""
    out, times = "", 1
    for w in ws:
        if w in ("double", "triple"):
            if times > 1:
                return None
            times = 2 if w == "double" else 3
        elif w in _EN_DIGIT:
            out += str(_EN_DIGIT[w]) * times
            times = 1
        else:
            return None
    return out if times == 1 else None


#: nineteen twenty-dollar bills、twenty twenty-five-minute sessions
_EN_COUNTED = re.compile(
    r"[ -](?:dollar|percent|minute|second|hour|day|year|mile|pound|page|foot|inch)", re.IGNORECASE
)


def _en_year(ws: list[str], pre: str, post: str) -> str | None:
    if ws[0] not in ("nineteen", "twenty") or len(ws) not in (2, 3) or _EN_COUNTED.match(post):
        return None
    rest = ws[1:]
    if rest[0] == "oh" and len(rest) == 2 and _EN_DIGIT.get(rest[1]):
        tail = _EN_DIGIT[rest[1]]
    else:
        tail = _en_below_100(rest) or 0
        if tail < 10:
            return None
    # 两组两位数连着念:年份(in nineteen ninety eight)还是价钱(it costs nineteen ninety nine = 19.99)
    # 只看前面的词。明说是年份的才转;说钱的、没有上下文的交给模型
    if _EN_PRICE_BEFORE.search(pre) or not _EN_YEAR_BEFORE.search(pre):
        return None
    return f"{19 if ws[0] == 'nineteen' else 20}{tail:02d}"


def _en_point(ws: list[str], pre: str, post: str) -> str | None:
    """小数和版本号:ninety eight point five、two point seven point two、two point three million"""
    scale = ""
    if ws[-1] in EN_SCALE:
        scale, ws = " " + ws[-1], ws[:-1]
    parts: list[list[str]] = [[]]
    for w in ws:
        if w == "point":
            parts.append([])
        else:
            parts[-1].append(w)
    if not all(parts) or any("and" in p for p in parts):
        return None
    if parts[0] == ["one"]:
        # at one point five people left
        if re.search(
            r"\b(?:at|the|that|this|some|any|another|my|your|his|her|their)[ ]+$", pre, re.I
        ):
            return None
        if _START.search(pre) and not (
            scale
            or _EN_PERCENT.match(post)
            or _EN_UNIT.match(post)
            or re.match(_END, post)
            or len(parts) > 2
        ):
            return None
    head = en_int(parts[0])
    if head is None:
        return None
    out = [str(head)]
    for p in parts[1:]:
        digits = _en_digits(p)
        if digits is None:
            v = _en_below_100(p)  # three point twelve
            if v is None:
                return None
            digits = str(v)
        out.append(digits)
    if scale and len(out) > 2:
        return None
    return ".".join(out) + scale


@dataclass
class _EnRun:
    start: int
    end: int
    words: list[str]
    out: str | None = None
    sure: bool = False
    value: int | None = None
    #: 连后面的 percent 一起换掉
    pct_end: int | None = None


def _decide_en(r: _EnRun, text: str) -> None:
    pre, post = _around(text, r.start, r.end)
    ws = r.words
    if _EN_NOT_AFTER.match(post) or re.match("[多几来]", post) or post[:1].isdigit():
        return
    if re.search(r"\b(?:catch|double|triple)[ ]+$", pre, re.IGNORECASE):
        return
    pct = _EN_PERCENT.match(post)
    if pct:
        r.pct_end = r.end + pct.end()
    if "point" in ws:
        r.out = _en_point(ws, pre, post)
        r.sure = r.out is not None
        return
    digits = _en_digits(ws)
    if digits is not None and len(ws) >= 2:
        r.pct_end = None
        n = len(digits)
        if n < 3 or ws[0] == "oh":
            return
        code = bool(_EN_CODE.search(pre[-60:]))
        step = {int(b) - int(a) for a, b in zip(digits, digits[1:], strict=False)}
        if len(step) == 1 and abs(next(iter(step))) <= 2 and not (code and n >= 4):
            return
        special = any(w in ("zero", "oh", "double", "triple") for w in ws[1:])
        r.out, r.sure = digits, n >= 5 or special or code
        return
    year = _en_year(ws, pre, post)
    if year:
        r.out, r.sure = year, pct is None
        return
    if "and" in ws and re.search(r"\bbetween[ ]+$", pre, re.IGNORECASE):
        return
    v = en_int(ws)
    if v is None:
        return
    r.value, r.out = v, str(v)
    if len(ws) >= 2 and ws[-1] in ("million", "billion"):
        head = en_int(ws[:-1])
        if head is None or head >= 1000:
            r.out = None
            return
        r.out = f"{head} {ws[-1]}"
    if ws[0] == "a" and len(ws) < 3:  # a hundred things
        r.out = None
    elif pct:
        r.sure = True
    elif len(ws) >= 2:
        r.sure = True
    elif 10 <= v:
        r.sure = bool(_EN_UNIT.match(post))
    elif v >= 2:
        r.sure = bool(_EN_MONEY.match(post)) and not re.search(r"\bmy[ ]+$", pre, re.IGNORECASE)


def _en_runs(text: str) -> list[_EnRun]:
    runs: list[_EnRun] = []
    for m in _EN_RUN.finditer(text):
        tokens = [(t.start(), t.end(), t.group().lower()) for t in _EN_TOKEN.finditer(m.group())]
        base = m.start()
        chunk: list[tuple[int, int, str]] = []

        def flush() -> None:
            while chunk and chunk[0][2] == "and":
                chunk.pop(0)
            while chunk and chunk[-1][2] in ("and", "double", "triple"):
                chunk.pop()
            # 「point five percent」「at this point twenty people」:point 前面没有数,说不准
            if chunk and chunk[0][2] != "point" and chunk[-1][2] != "point":
                words = [w for _, _, w in chunk]
                runs.append(_EnRun(base + chunk[0][0], base + chunk[-1][1], words))
            chunk.clear()

        for tok in tokens:
            # 「hundred and five」的 and 是数里面的;「fifty five and sixty two」是两个数
            if tok[2] == "and" and (not chunk or chunk[-1][2] not in ("hundred", *EN_SCALE)):
                flush()
                continue
            chunk.append(tok)
        flush()
    return runs


_EN_PHONE = re.compile(
    rf"(?<![A-Za-z0-9'’-])((?:(?:{'|'.join(_EN_DIGIT)})[ ,-]+){{6,10}}(?:{'|'.join(_EN_DIGIT)})){_EN_END}",
    re.IGNORECASE,
)


def _en_phone(m: re.Match) -> str | None:
    """five five five, zero one four seven:分段念的电话号码。"""
    groups = [
        _en_digits(re.findall("[a-z]+", g.lower())) or "" for g in re.split(r"\s*,\s*", m.group(1))
    ]
    if len(groups) < 2 or [len(g) for g in groups] not in ([3, 4], [3, 3, 4], [1, 3, 3, 4]):
        return None
    whole = "".join(groups)
    if len({int(b) - int(a) for a, b in zip(whole, whole[1:], strict=False)}) == 1:
        return None
    return "-".join(groups)


# ════════════════════════════ 合起来 ════════════════════════════


def has_number_word(word: str) -> bool:
    """词里有没有汉字或英文的数词。"""
    return bool(re.search(f"[{_NUM}]", word) or _EN_RUN.search(word))


def _overlaps(spans: list[tuple[int, int]], s: int, e: int) -> bool:
    return any(s < b and a < e for a, b in spans)


def convert(text: str, keep: Iterable[str] = ()) -> str:
    """把 `text` 里有把握的数字写成阿拉伯数字。`keep` 是要原样留着的词(个人词库)。"""
    locked = [m.span() for pat in (_FIXED, _EN_FIXED, _BOOK) for m in pat.finditer(text)]
    for word in keep:
        if word:
            locked += [m.span() for m in re.finditer(re.escape(word), text)]
    edits: list[tuple[int, int, str]] = []

    def add(s: int, e: int, out: str) -> None:
        if not _overlaps(locked, s, e):
            edits.append((s, e, out))
            locked.append((s, e))

    for m in _DATE.finditer(text):
        if not re.search(f"[{_NUM}][到至]$", text[max(0, m.start() - 2) : m.start()]):  # 三到五月份
            add(*m.span(), _date(m))
    for m in _GROUPED.finditer(text):
        if joined := _grouped_phone(m):
            add(*m.span(), joined)
    for s, e, out in _clocks(text):
        add(s, e, out)

    runs = [
        _Run(m.start(), m.end(), m.group(), bool(m[1]), m[2])
        for m in _RUN.finditer(text)
        if not _overlaps(locked, *m.span())
    ]
    for r in runs:
        _decide(r, text)
    _link(runs, text)
    seen = {r.raw for r in runs if r.sure and r.out and r.kind in ("decimal", "digits", "version")}
    for r in runs:
        if r.out and (r.sure or (r.raw in seen and r.kind != "single")):
            add(r.start, r.end, r.out)

    for m in _EN_PHONE.finditer(text):
        if joined := _en_phone(m):
            add(*m.span(1), joined)
    en = [r for r in _en_runs(text) if not _overlaps(locked, r.start, r.end)]
    for r in en:
        _decide_en(r, text)
    for a, b in zip(en, en[1:], strict=False):
        if text[a.end : b.start].lower() not in (" to ", " or ", "-to-"):
            continue
        if a.value is not None and b.value is not None and a.value < 100 <= b.value:
            a.sure = b.sure = False  # one or two hundred、five to ten thousand
        elif a.out and b.out and b.sure:
            a.sure = True
        elif a.sure and b.out and (b.value or 0) >= 10:
            b.sure = True
    for r in en:
        if r.out and r.sure:
            if r.pct_end is not None:
                add(r.start, r.pct_end, r.out + "%")
            else:
                add(r.start, r.end, r.out)

    for s, e, out in sorted(edits, reverse=True):
        if re.search(r"(?<![A-Za-z])[a-z]{2,}$", text[max(0, s - 30) : s]):
            out = " " + out  # all in一百 → all in 100;RTX四零九零、iPhone十五 不空
        text = text[:s] + out + text[e:]
    return text


def enabled() -> bool:
    """`VIF_SPOKEN_NUMBERS=0` 关掉这一步(排查问题、评测时比较用)。识别服务和 LLM 服务都看它。"""
    return os.getenv("VIF_SPOKEN_NUMBERS", "1").strip().lower() not in ("0", "false", "off")


# ════════════════════════════ 核对 LLM 写出来的数 ════════════════════════════
#
# LLM 整理完,输出里写成阿拉伯数字的数得在原文里找得到(services/llm_server.py 的 reject_reason):
# 实测 E4B 把规则已经写好的「40021块」抄成了「4021 元」。原文这一边宁多勿少 —— 能读成数的都算上,
# 找不到才算模型抄错或者编出来的。

#: 千分位的逗号
_THOUSANDS = re.compile(r"(?<=\d),(?=\d{3}(?!\d))")
#: 分组写的长号码:138 0013 8000、010-6655-1234
_DIGIT_GROUPS = re.compile(r"(?<![\d.])\d{2,4}(?:[- ]\d{3,8}){1,3}(?![\d.])")
_ARABIC = re.compile(r"(?<![\d.])(\d+(?:\.\d+)*)(?:\s*(万|亿|[kK](?![A-Za-z])))?")
_AR_SCALE = {"万": WAN, "亿": YI, "k": 1000, "K": 1000}
_APPROX = re.compile(f"([{_D}])([{_D}])([十百千万亿])")
#: 单位夹在中间念的小数:二十五块八、三十八度五、一米七六、九秒五八
_UNIT_DECIMAL = re.compile(
    f"([{_NUM}]+|\\d+)(?:块|元|度|米|秒|斤|公斤|寸)([{_D}]{{1,2}}|\\d{{1,2}})(?![{_NUM}\\d])"
)
#: 「三个半」「一万半」「twelve and a half」:再加半个
_HALF = re.compile(f"([{_NUM}]+)个?半")


def _canon(s: str) -> str:
    try:
        return f"{Decimal(s).normalize():f}"
    except ArithmeticError:
        return s


def _join_groups(m: re.Match) -> str:
    joined = re.sub(r"[- ]", "", m.group())
    return joined if len(joined) >= 8 else m.group()


def arabic_numbers(text: str) -> list[tuple[str, set[str], list[str]]]:
    """写成阿拉伯数字的数:(写法, 这个写法可能是的值, 分组写的各组)。「35万」是 35 也是 350000;
    「138 0013 8000」按一个数比,各组另外列出来(「1-800-555-1212」是一段一段念的)。"""
    text = _THOUSANDS.sub("", text)
    groups = {}
    for m in _DIGIT_GROUPS.finditer(text):
        joined = _join_groups(m)
        if joined != m.group():
            groups[joined] = re.split(r"[- ]", m.group())
    text = _DIGIT_GROUPS.sub(_join_groups, text)
    found = []
    for m in _ARABIC.finditer(text):
        num, scale = m.group(1), m.group(2)
        if num.count(".") >= 2:  # 版本号、IP
            found.append((num, {num}, [num]))
            continue
        vals = {num, _canon(num)}
        if scale:
            vals.add(_canon(str(Decimal(num) * _AR_SCALE[scale])))
        found.append((num, vals, groups.get(num, [num])))
    return found


def _cn_piece(s: str) -> set[str]:
    """一段没有「点」的汉字数:按带单位读、一位一位读、约数的两头,能读出来的都算。

    连着的字不一定是一个数(「一千八一个月」),所以每一截都试。
    """
    vals = {"100"} if s in ("百", "百分") else set()  # 百分之百、百分百
    for i in range(len(s)):
        for j in range(i + 1, min(len(s), i + 24) + 1):
            if v := parse_int(s[i:j]):
                vals.add(str(v[0]))
    if _DIGITS_ONLY.fullmatch(s):
        vals.add(read_digits(s))
    for m in _APPROX.finditer(s):  # 三四百、七八千、一百二三十
        unit = UNIT.get(m[3]) or {"万": WAN, "亿": YI}[m[3]]
        head = parse_int(s[: m.start()]) if m.start() else (0, False)
        base = head[0] if head and not head[1] else 0
        vals |= {str(base + DIGIT[m[1]] * unit), str(base + DIGIT[m[2]] * unit)}
    return vals


def _int_of(s: str) -> int | None:
    if s.isdigit():
        return int(s)
    v = parse_int(s)
    return v[0] if v else None


def _cn_values(text: str) -> set[str]:
    vals: set[str] = set()
    for m in re.finditer(f"[{_NUM}点]+", text):
        pieces = [p for p in m.group().split("点")]
        each = [_cn_piece(p) if p else set() for p in pieces]
        for v in each:
            vals |= v
        if len(pieces) >= 2 and all(each):
            whole = sorted(each[0])[0]
            if len(pieces) == 2 and _DIGITS_ONLY.fullmatch(pieces[1]):  # 小数:九十八点五
                vals.add(_canon(f"{whole}.{read_digits(pieces[1])}"))
            # 版本号、IP:二点七点二、一九二点一六八点一点一
            vals.add(".".join(sorted(v, key=len)[0] for v in each))
    for m in _UNIT_DECIMAL.finditer(text):
        whole = _int_of(m[1])
        frac = m[2] if m[2].isdigit() else read_digits(m[2])
        if whole is not None:
            vals.add(_canon(f"{whole}.{frac}"))
    for m in _HALF.finditer(text):
        if (whole := _int_of(m[1])) is not None:
            vals.add(_canon(f"{whole}.5"))
    return vals


def _en_values(text: str) -> set[str]:
    vals: set[str] = set()
    for m in _EN_RUN.finditer(text):
        ws = [w for w in re.findall(r"[a-z]+", m.group().lower()) if w != "a"]
        whole, _, frac = " ".join(ws).partition(" point ")
        wws = whole.split()
        ints: set[str] = set()
        # 每一截都试:two hundred and three hundred;一位一位念的接一个数:one eight hundred → 1800
        for i in range(len(wws)):
            for j in range(i + 1, min(len(wws), i + 8) + 1):
                for v in (en_int(wws[i:j]), _en_digits(wws[i:j])):
                    if v is not None:
                        ints.add(str(v))
                for k in range(i + 1, j):
                    a, b = _en_digits(wws[i:k]), en_int(wws[k:j])
                    if a is not None and b is not None:
                        ints.add(f"{a}{b}")
        for i in range(1, len(wws)):
            a, b = _en_below_100(wws[:i]), _en_below_100(wws[i:])
            if a and b is not None and b >= 10:
                if a >= 10:  # nineteen ninety eight → 1998,说钱时是 19.99
                    ints |= {f"{a}{b}", f"{a}.{b}"}
                else:  # one fifty → 150,seven forty seven → 747
                    ints.add(str(a * 100 + b))
        vals |= ints
        digits = [_EN_DIGIT.get(w) for w in frac.split()]
        if frac and None not in digits:
            vals |= {_canon(f"{v}.{''.join(map(str, digits))}") for v in ints}
        after = text[m.end() :]
        whole_ints = [int(v) for v in ints if v.isdigit()]
        if re.match(r"(?:[ -]+and)?[ -]+a half\b", after, re.IGNORECASE):  # twelve and a half
            vals |= {_canon(f"{v}.5") for v in whole_ints}
        if o := re.match(rf"[ -]+({'|'.join(_EN_ORDINAL)})\b", after, re.IGNORECASE):
            vals |= {str(v + _EN_ORDINAL[o[1].lower()]) for v in whole_ints}  # twenty fifth
        if c := re.match(
            r"[ ]+(?:dollars?|bucks|euros?)[ ]+and[ ]+((?:[a-z]+[ -]?){1,2}?)[ ]+cents?\b",
            after,
            re.IGNORECASE,
        ):
            cents = _en_below_100(c[1].lower().replace("-", " ").split())
            if cents is not None and cents < 100:  # nineteen dollars and ninety nine cents
                vals |= {f"{v}.{cents:02d}" for v in whole_ints}
    return vals


_EN_ORDINAL = {
    w: i
    for i, w in enumerate("first second third fourth fifth sixth seventh eighth ninth".split(), 1)
}


#: 规则已经写成「19 dollars and 99 cents」的,合起来是 19.99
_AR_CENTS = re.compile(
    r"(\d+)[ ]+(?:dollars?|bucks|euros?)[ ]+and[ ]+(\d{1,2})[ ]+cents?\b", re.IGNORECASE
)


def number_values(text: str) -> set[str]:
    """文字里所有能读成数的值(十进制写法):阿拉伯数字、汉字的、英文的。"""
    vals = set().union(*(v for _, v, _ in arabic_numbers(text))) if text else set()
    vals |= {f"{int(m[1])}.{int(m[2]):02d}" for m in _AR_CENTS.finditer(text)}
    return vals | _cn_values(text) | _en_values(text)


def unseen_numbers(source: str, output: str, min_digits: int = 3) -> list[str]:
    """`output` 里写成阿拉伯数字、`source` 里读不出来的数(按值比)。

    不到 `min_digits` 位的不查:钟点(「两点半」→ 2:30、「下午三点」→ 15:00)这类换算对不上,
    而抄掉一位、照示例补位的,实测都出在三位以上的数上。
    """
    known = number_values(source)

    def seen(vals: set[str], parts: list[str]) -> bool:
        if vals & known:
            return True
        return len(parts) > 1 and all({p, _canon(p)} & known for p in parts)

    return [
        tok
        for tok, vals, parts in arabic_numbers(output)
        if sum(c.isdigit() for c in tok) >= min_digits and not seen(vals, parts)
    ]

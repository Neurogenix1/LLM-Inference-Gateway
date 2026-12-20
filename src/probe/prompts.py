"""Synthetic prompt builders shared by the probe experiments.

Target lengths are approximate by design. The backend's own
``usage.prompt_tokens`` is always the source of truth reported by the probe.
"""

# Must match the gateway's DEFAULT_PER_MESSAGE_OVERHEAD so the probe's estimate
# follows the same formula the gateway uses for reservations.
PER_MESSAGE_OVERHEAD = 4

SENTENCES = (
    "The morning train leaves the quiet station before the sun rises over the hills.",
    "A small boat drifts slowly across the calm lake while birds circle above the water.",
    "The old library keeps its windows open in summer so the warm air can move between the shelves.",
    "Farmers walk through the green fields and check the rows of young plants after the rain.",
)

# Varied English prose pieces for E5: mixed-radix combinations give thousands of
# distinct sentences, so long calibrated prompts are not one repeated sentence.
VARIED_ACTORS = (
    "The morning train",
    "A small fishing boat",
    "The old librarian",
    "A group of farmers",
    "The village baker",
    "A young cyclist",
    "The river ferry",
    "An experienced carpenter",
    "The night watchman",
    "A curious student",
    "The mountain guide",
    "A tired gardener",
)

VARIED_ACTIONS = (
    "crossed the quiet valley",
    "checked the wooden bridge",
    "followed the narrow road",
    "waited beside the stone fountain",
    "carried a heavy basket",
    "painted the faded fence",
    "counted the passing clouds",
    "repaired the broken gate",
    "watched the distant harbor",
    "sorted the autumn harvest",
    "measured the shallow stream",
    "studied the weathered map",
)

VARIED_DETAILS = (
    "before the first bell rang",
    "while the evening wind moved through the trees",
    "after the long rain had finally stopped",
    "near the market square",
    "under a wide gray sky",
    "beside the old stone wall",
    "during the quiet hour before dawn",
    "as the lamps along the street began to glow",
    "with a notebook tucked under one arm",
    "and left a careful record in the ledger",
    "until the last cart reached the village",
    "while the neighbors exchanged morning greetings",
)

# Varied Persian prose for E2 --lang fa. Every sentence is different; the
# builder cycles through the pool and truncates to the target character count.
PERSIAN_SENTENCES = (
    "صبح زود، قطار از ایستگاه کوچک راه افتاد و به سمت تپه‌های سبز حرکت کرد.",
    "ماهیگیران کنار دریاچه نشسته بودند و تورهای خود را با دقت آماده می‌کردند.",
    "کتابخانه قدیمی پنجره‌هایش را باز گذاشته بود تا نسیم بهاری میان قفسه‌ها بچرخد.",
    "کشاورزان پس از باران به مزرعه رفتند و ردیف بوته‌های تازه را بررسی کردند.",
    "کودکان در حیاط مدرسه بازی می‌کردند و صدای خنده‌شان در کوچه می‌پیچید.",
    "پیرمرد روی نیمکت سنگی نشست و به مسافران خسته سلام کرد.",
    "در بازار شهر، بوی نان تازه و ادویه همه رهگذران را به خود جذب می‌کرد.",
    "باران آرام بر بام خانه‌های خشتی می‌بارید و خیابان‌ها را براق کرده بود.",
    "دانشجویان در سالن مطالعه کتاب می‌خواندند و یادداشت‌های خود را مرتب می‌نوشتند.",
    "کوهنوردان پیش از طلوع آفتاب به قله رسیدند و منظره دره را تماشا کردند.",
    "باغبان گل‌های رنگارنگ را آب داد و شاخه‌های خشک را با دقت هرس کرد.",
    "در روستای دورافتاده، اهالی برای جشن پاییزی دور هم جمع شده بودند.",
    "راننده اتوبوس در ایستگاه توقف کرد تا مسافران پیاده شوند و استراحت کنند.",
    "معلم روی تخته سیاه نام شهرها را نوشت و از دانش‌آموزان پرسش کرد.",
    "خریداران در میدان میوه و تره‌بار سیب‌های سرخ و انار تازه را انتخاب می‌کردند.",
)

CONTEXT_INSTRUCTION = "\n\nReply with OK."

ROLE_SEQUENCES = {
    1: ("user",),
    3: ("user", "assistant", "user"),
    6: ("system", "user", "assistant", "user", "assistant", "user"),
}


def approx_token_count(text: str) -> int:
    """Return the gateway's fallback estimate: characters / 4, rounded up."""
    return (len(text) + 3) // 4


def build_synthetic_text(target_tokens: int) -> str:
    """Repeat plain sentences until the approximate token count reaches target."""
    if target_tokens <= 0:
        return ""
    target_chars = target_tokens * 4
    parts: list[str] = []
    length = 0
    index = 0
    while length < target_chars:
        sentence = SENTENCES[index % len(SENTENCES)] + " "
        parts.append(sentence)
        length += len(sentence)
        index += 1
    return "".join(parts).strip()


def build_varied_text(target_tokens: int) -> str:
    """Build varied English prose with distinct sentences until target size."""
    if target_tokens <= 0:
        return ""
    target_chars = target_tokens * 4
    actors = len(VARIED_ACTORS)
    actions = len(VARIED_ACTIONS)
    details = len(VARIED_DETAILS)
    total = actors * actions * details
    parts: list[str] = []
    length = 0
    index = 0
    while length < target_chars:
        # WHY mixed radix: each index maps to a unique (actor, action, detail)
        # triple for the first `total` sentences, so sentences do not repeat.
        slot = index % total
        actor = VARIED_ACTORS[slot % actors]
        action = VARIED_ACTIONS[(slot // actors) % actions]
        detail = VARIED_DETAILS[(slot // (actors * actions)) % details]
        sentence = f"{actor} {action} {detail}. "
        parts.append(sentence)
        length += len(sentence)
        index += 1
    return "".join(parts).strip()


def _fill_sentences(sentences: tuple[str, ...], target_chars: int) -> str:
    parts: list[str] = []
    length = 0
    index = 0
    while length < target_chars:
        sentence = sentences[index % len(sentences)] + " "
        parts.append(sentence)
        length += len(sentence)
        index += 1
    return "".join(parts).strip()[:target_chars]


def _code_block(index: int) -> str:
    return (
        f"def score_{index}(items_{index}, cap_{index}=5):\n"
        f"    total_{index} = 0\n"
        f"    for value_{index} in items_{index}:\n"
        f"        if value_{index} > cap_{index}:\n"
        f"            total_{index} += value_{index} * 2\n"
        f"    return total_{index}\n\n"
    )


def build_code_text(target_chars: int) -> str:
    """Repeat a Python snippet with varied identifiers to target_chars."""
    parts: list[str] = []
    length = 0
    index = 1
    while length < target_chars:
        block = _code_block(index)
        parts.append(block)
        length += len(block)
        index += 1
    return "".join(parts)[:target_chars]


def build_usage_text(language: str, target_tokens: int) -> str:
    """E2 message text for en, fa (varied Persian prose), or code.

    fa and code are sized to the exact character length of the en text so all
    three languages share the same approx count per message.
    """
    en_text = build_synthetic_text(target_tokens)
    if language == "en":
        return en_text
    if language == "fa":
        return _fill_sentences(PERSIAN_SENTENCES, len(en_text))
    if language == "code":
        return build_code_text(len(en_text))
    raise ValueError(f"unknown usage language: {language!r}")


def build_continue_prompt(target_tokens: int) -> str:
    return (
        build_synthetic_text(target_tokens)
        + "\n\nContinue the text above with one short paragraph."
    )


def build_length_prompt(target_tokens: int) -> str:
    return (
        build_synthetic_text(target_tokens)
        + "\n\nSummarize the text above in one sentence."
    )


def build_long_answer_prompt() -> str:
    return (
        build_synthetic_text(40)
        + "\n\nWrite a long, detailed explanation of why regular exercise is useful. "
        "Write several paragraphs and do not stop early."
    )


def build_context_prompt(target_tokens: int) -> str:
    """Varied prose near target approx tokens plus a short instruction."""
    suffix_tokens = approx_token_count(CONTEXT_INSTRUCTION)
    text_tokens = max(1, target_tokens - suffix_tokens)
    return build_varied_text(text_tokens) + CONTEXT_INSTRUCTION


def build_conversation(message_count: int, content: str) -> list[dict[str, str]]:
    """Build a valid conversation shape for the E2 message-count comparison."""
    roles = ROLE_SEQUENCES[message_count]
    return [{"role": role, "content": content} for role in roles]


def _content_of(message: dict) -> str:
    content = message.get("content")
    return content if isinstance(content, str) else ""


def approx_prompt_tokens(messages: list[dict]) -> int:
    """Gateway-style estimate: per-message overhead plus ceil(chars / 4)."""
    return sum(
        PER_MESSAGE_OVERHEAD + approx_token_count(_content_of(message))
        for message in messages
    )


def tokenizer_prompt_tokens(tokenizer, messages: list[dict]) -> int:
    """Gateway-style exact count: per-message overhead plus tokenizer count."""
    total = 0
    for message in messages:
        encoding = tokenizer.encode(_content_of(message), add_special_tokens=False)
        total += PER_MESSAGE_OVERHEAD + len(encoding.ids)
    return total

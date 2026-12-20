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
    return build_synthetic_text(target_tokens) + "\n\nReply with OK."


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

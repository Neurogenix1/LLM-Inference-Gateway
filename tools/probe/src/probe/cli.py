"""Command-line entry point for the Ollama backend probe."""

from __future__ import annotations

import argparse
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

from . import __version__
from .experiments import (
    run_compat_suite,
    run_concurrency_suite,
    run_context_max_tokens_suite,
    run_context_suite,
    run_length_suite,
    run_maxtokens_suite,
    run_stream_suite,
    run_usage_suite,
)
from .report import print_report
from .transport import (
    DEFAULT_BASE_URL,
    DEFAULT_TIMEOUT_S,
    endpoint_url,
    make_client,
)

DEFAULT_REPEAT = 3
DEFAULT_LEVELS = "1,2,3,4"
DEFAULT_SIZES = "100,500,1500,3000"
DEFAULT_CALIBRATION_TOKENS = 1000
DEFAULT_MAX_TOKENS = 1024
DEFAULT_E5B_MAX_TOKENS = [1024, 2048]
DEFAULT_E5B_BASELINE_TOKENS = 6000
DEFAULT_E5B_BASELINE_MAX_TOKENS = 1024
DEFAULT_E7_MAX_TOKENS = 20

EXPERIMENT_IDS = {
    "stream": "E1",
    "usage": "E2",
    "concurrency": "E3",
    "length": "E4",
    "ctx": "E5",
    "ctxb": "E5b",
    "compat": "E6",
    "maxtokens": "E7",
}


def positive_int(value: str) -> int:
    try:
        number = int(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("must be an integer") from exc
    if number < 1:
        raise argparse.ArgumentTypeError("must be >= 1")
    return number


def positive_float(value: str) -> float:
    try:
        number = float(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("must be a number") from exc
    if number <= 0:
        raise argparse.ArgumentTypeError("must be > 0")
    return number


def positive_int_list(value: str) -> list[int]:
    parts = [part.strip() for part in value.split(",")]
    if not parts or any(not part for part in parts):
        raise argparse.ArgumentTypeError(
            "expected comma-separated positive integers, e.g. 1,2,3"
        )
    numbers = []
    for part in parts:
        try:
            number = int(part)
        except ValueError as exc:
            raise argparse.ArgumentTypeError(
                f"invalid integer {part!r} in comma-separated list"
            ) from exc
        if number < 1:
            raise argparse.ArgumentTypeError(
                "all comma-separated values must be >= 1"
            )
        numbers.append(number)
    return numbers


def build_parser() -> argparse.ArgumentParser:
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument(
        "--model",
        required=True,
        help="Ollama model name (passed as the request 'model')",
    )
    common.add_argument(
        "--base-url",
        default=DEFAULT_BASE_URL,
        help=f"Ollama root URL (default: {DEFAULT_BASE_URL})",
    )
    common.add_argument(
        "--repeat",
        type=positive_int,
        default=DEFAULT_REPEAT,
        help=f"repeats per measurement (default: {DEFAULT_REPEAT})",
    )
    common.add_argument(
        "--out",
        default="results/",
        help="directory for the JSON result file (default: results/)",
    )
    common.add_argument(
        "--timeout",
        type=positive_float,
        default=DEFAULT_TIMEOUT_S,
        help=f"per-request HTTP timeout in seconds (default: {DEFAULT_TIMEOUT_S:g})",
    )
    common.add_argument(
        "--note",
        metavar="TEXT",
        default=None,
        help="free-form note stored in the JSON and shown in the summary",
    )

    parser = argparse.ArgumentParser(
        prog="probe",
        description=(
            "Measure a real Ollama OpenAI-compatible backend "
            "(/v1/chat/completions) for gateway capacity planning."
        ),
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    stream = subparsers.add_parser(
        "stream",
        parents=[common],
        help="E1: header vs first-token timing, repeats (cold/warm label)",
    )
    stream.add_argument(
        "--label",
        choices=("cold", "warm"),
        default="warm",
        help="label this run cold or warm (default: warm); cold prints a reminder",
    )
    stream.add_argument(
        "--max-tokens",
        type=positive_int,
        default=DEFAULT_MAX_TOKENS,
        metavar="N",
        help=f"max_tokens sent to the backend (default: {DEFAULT_MAX_TOKENS})",
    )

    usage = subparsers.add_parser(
        "usage",
        parents=[common],
        help="E2: backend usage.prompt_tokens vs our count for 1/3/6 messages",
    )
    usage.add_argument(
        "--tokenizer",
        metavar="PATH",
        default=None,
        help=(
            "optional Hugging Face tokenizer.json for exact counts "
            "(needs `uv run --extra tokenizers ...`)"
        ),
    )
    usage.add_argument(
        "--lang",
        choices=("en", "fa", "code"),
        default="en",
        help=(
            "message text language/kind: en synthetic sentences, fa varied "
            "Persian prose, code Python snippet with varied identifiers "
            "(default: en)"
        ),
    )

    concurrency = subparsers.add_parser(
        "concurrency",
        parents=[common],
        help="E3: N simultaneous streams, per-request and aggregate tokens/s",
    )
    concurrency.add_argument(
        "--levels",
        type=positive_int_list,
        default=DEFAULT_LEVELS,
        help=f"comma-separated concurrency levels (default: {DEFAULT_LEVELS})",
    )
    concurrency.add_argument(
        "--max-tokens",
        type=positive_int,
        default=DEFAULT_MAX_TOKENS,
        metavar="N",
        help=f"max_tokens sent to the backend (default: {DEFAULT_MAX_TOKENS})",
    )
    concurrency.add_argument(
        "--vary-prompt",
        action="store_true",
        help=(
            "prepend a unique random token to the start of every request "
            "prompt so concurrent/repeated prompts cannot hit the prefix cache"
        ),
    )

    length = subparsers.add_parser(
        "length",
        parents=[common],
        help="E4: prompt-length scaling across target sizes",
    )
    length.add_argument(
        "--sizes",
        type=positive_int_list,
        default=DEFAULT_SIZES,
        help=f"comma-separated approximate prompt token sizes (default: {DEFAULT_SIZES})",
    )
    length.add_argument(
        "--max-tokens",
        type=positive_int,
        default=DEFAULT_MAX_TOKENS,
        metavar="N",
        help=f"max_tokens sent to the backend (default: {DEFAULT_MAX_TOKENS})",
    )
    length.add_argument(
        "--vary-prompt",
        action="store_true",
        help=(
            "prepend a unique random token to the start of every request "
            "prompt so repeats cannot hit the prefix cache"
        ),
    )

    ctx = subparsers.add_parser(
        "ctx",
        parents=[common],
        help=(
            "E5: calibrated oversized prompts (1.25x/1.6x context) - "
            "error, truncated, or works"
        ),
    )
    ctx.add_argument(
        "--calibration-tokens",
        type=positive_int,
        default=DEFAULT_CALIBRATION_TOKENS,
        metavar="N",
        help=(
            "approximate tokens for the calibration prompt used to compute "
            f"the backend/approx ratio (default: {DEFAULT_CALIBRATION_TOKENS})"
        ),
    )
    ctx.add_argument(
        "--context-size",
        type=positive_int,
        default=None,
        metavar="N",
        help=(
            "optional override for the context size normally read from "
            "`ollama ps` (CONTEXT column)"
        ),
    )

    ctxb = subparsers.add_parser(
        "ctxb",
        parents=[common],
        help=(
            "E5b: calibrated 1.25x-context prompt with larger max_tokens "
            "plus a ~6000-token baseline"
        ),
    )
    ctxb.add_argument(
        "--calibration-tokens",
        type=positive_int,
        default=DEFAULT_CALIBRATION_TOKENS,
        metavar="N",
        help=(
            "approximate tokens for the calibration prompt used to compute "
            f"the backend/approx ratio (default: {DEFAULT_CALIBRATION_TOKENS})"
        ),
    )
    ctxb.add_argument(
        "--context-size",
        type=positive_int,
        default=None,
        metavar="N",
        help=(
            "optional override for the context size normally read from "
            "`ollama ps` (CONTEXT column)"
        ),
    )
    ctxb.add_argument(
        "--max-tokens",
        type=positive_int_list,
        default=DEFAULT_E5B_MAX_TOKENS,
        metavar="N,N",
        help=(
            "comma-separated max_tokens values for the calibrated "
            "1.25x-context prompt (default: 1024,2048)"
        ),
    )
    ctxb.add_argument(
        "--baseline-tokens",
        type=positive_int,
        default=DEFAULT_E5B_BASELINE_TOKENS,
        metavar="N",
        help=(
            "target real tokens for the single baseline prompt "
            f"(default: {DEFAULT_E5B_BASELINE_TOKENS})"
        ),
    )
    ctxb.add_argument(
        "--baseline-max-tokens",
        type=positive_int,
        default=DEFAULT_E5B_BASELINE_MAX_TOKENS,
        metavar="N",
        help=(
            "max_tokens for the single baseline request "
            f"(default: {DEFAULT_E5B_BASELINE_MAX_TOKENS})"
        ),
    )

    compat = subparsers.add_parser(
        "compat",
        parents=[common],
        help="E6: stream:false, stream:true+stream_options, null content + tools",
    )
    compat.add_argument(
        "--max-tokens",
        type=positive_int,
        default=DEFAULT_MAX_TOKENS,
        metavar="N",
        help=f"max_tokens sent to the backend (default: {DEFAULT_MAX_TOKENS})",
    )
    maxtokens = subparsers.add_parser(
        "maxtokens",
        parents=[common],
        help=(
            "E7: long-answer request with a small max_tokens cap "
            f"(default: {DEFAULT_E7_MAX_TOKENS})"
        ),
    )
    maxtokens.add_argument(
        "--max-tokens",
        type=positive_int,
        default=DEFAULT_E7_MAX_TOKENS,
        metavar="N",
        help=(
            "max_tokens cap sent to the backend "
            f"(default: {DEFAULT_E7_MAX_TOKENS})"
        ),
    )
    return parser


def print_reminder(label: str, model: str, repeat: int) -> None:
    if label == "cold":
        print(
            "REMINDER (cold run): unload the model before starting, e.g. "
            f"`ollama stop {model}` (or restart Ollama), and confirm `ollama ps` "
            "does not list it."
        )
        print(
            "  The first request then includes model load time; the label is "
            "recorded in the JSON."
        )
        if repeat > 1:
            print(
                f"  NOTE: --repeat {repeat} sends the request {repeat} times; "
                "repeat 1 can be cold while later repeats are warm. Use "
                "--repeat 1 for a clean cold measurement."
            )
    else:
        print(
            "REMINDER (warm run): make sure the model is already loaded before "
            "starting (run a warm-up request or a previous run; check "
            "`ollama ps`)."
        )
        print(
            "  Otherwise repeat 1 may still include model load time; the label "
            "is recorded in the JSON."
        )
    print()


def build_environment(
    args: argparse.Namespace, timestamp: str, endpoint: str
) -> dict:
    environment = {
        "model": args.model,
        "base_url": args.base_url,
        "endpoint": endpoint,
        "repeat": args.repeat,
        "timestamp": timestamp,
        "probe_version": __version__,
        "temperature": 0,
        "timeout_s": args.timeout,
        "note": args.note,
    }
    if args.command == "stream":
        environment["label"] = args.label
        environment["max_tokens"] = args.max_tokens
    elif args.command == "usage":
        environment["tokenizer"] = args.tokenizer
        environment["lang"] = args.lang
    elif args.command == "concurrency":
        environment["levels"] = args.levels
        environment["max_tokens"] = args.max_tokens
        environment["vary_prompt"] = args.vary_prompt
    elif args.command == "length":
        environment["sizes"] = args.sizes
        environment["max_tokens"] = args.max_tokens
        environment["vary_prompt"] = args.vary_prompt
    elif args.command == "ctx":
        environment["calibration_tokens"] = args.calibration_tokens
        environment["context_size"] = args.context_size
        environment["max_tokens"] = 1
    elif args.command == "ctxb":
        environment["calibration_tokens"] = args.calibration_tokens
        environment["context_size"] = args.context_size
        environment["max_tokens"] = args.max_tokens
        environment["baseline_tokens"] = args.baseline_tokens
        environment["baseline_max_tokens"] = args.baseline_max_tokens
    elif args.command in ("compat", "maxtokens"):
        environment["max_tokens"] = args.max_tokens
    return environment


def run_experiment(args: argparse.Namespace, client, endpoint: str) -> dict:
    if args.command == "stream":
        return run_stream_suite(
            client,
            endpoint,
            args.model,
            args.repeat,
            args.label,
            args.max_tokens,
        )
    if args.command == "usage":
        return run_usage_suite(
            client, endpoint, args.model, args.repeat, args.tokenizer, args.lang
        )
    if args.command == "concurrency":
        return run_concurrency_suite(
            client,
            endpoint,
            args.model,
            args.repeat,
            args.levels,
            args.max_tokens,
            args.vary_prompt,
        )
    if args.command == "length":
        return run_length_suite(
            client,
            endpoint,
            args.model,
            args.repeat,
            args.sizes,
            args.max_tokens,
            args.vary_prompt,
        )
    if args.command == "ctx":
        return run_context_suite(
            client,
            endpoint,
            args.model,
            args.repeat,
            args.calibration_tokens,
            args.context_size,
        )
    if args.command == "ctxb":
        return run_context_max_tokens_suite(
            client,
            endpoint,
            args.model,
            args.repeat,
            args.calibration_tokens,
            args.context_size,
            tuple(args.max_tokens),
            args.baseline_tokens,
            args.baseline_max_tokens,
        )
    if args.command == "compat":
        return run_compat_suite(
            client, endpoint, args.model, args.repeat, args.max_tokens
        )
    if args.command == "maxtokens":
        return run_maxtokens_suite(
            client, endpoint, args.model, args.repeat, args.max_tokens
        )
    raise AssertionError(f"unhandled command: {args.command}")


def safe_filename_part(text: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9._-]+", "-", text).strip("-")
    return cleaned or "model"


def write_json(
    payload: dict, out_dir: str, command: str, model: str, timestamp: str
) -> tuple[Path | None, str | None]:
    stamp = timestamp.replace("-", "").replace(":", "")
    base = f"{command}-{safe_filename_part(model)}-{stamp}"
    try:
        directory = Path(out_dir)
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / f"{base}.json"
        suffix = 2
        while path.exists():
            path = directory / f"{base}-{suffix}.json"
            suffix += 1
        with path.open("w", encoding="utf-8") as handle:
            json.dump(payload, handle, indent=2, ensure_ascii=False, allow_nan=False)
            handle.write("\n")
        return path, None
    except Exception as exc:
        return None, f"{type(exc).__name__}: {exc}"


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    endpoint = endpoint_url(args.base_url)
    timestamp = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    environment = build_environment(args, timestamp, endpoint)

    if args.command == "stream":
        print_reminder(args.label, args.model, args.repeat)

    max_connections = 100
    if args.command == "concurrency":
        max_connections = max(max_connections, max(args.levels))

    with make_client(args.timeout, max_connections=max_connections) as client:
        data = run_experiment(args, client, endpoint)

    payload = {
        "schema_version": 1,
        "command": args.command,
        "experiment": EXPERIMENT_IDS.get(args.command, args.command),
        "timestamp": timestamp,
        "environment": environment,
        "data": data,
    }
    print_report(args.command, environment, data)

    path, error = write_json(
        payload, args.out, args.command, args.model, timestamp
    )
    if error is not None:
        print(
            f"WARNING: could not write JSON result to {args.out!r}: {error}",
            file=sys.stderr,
        )
    elif path is not None:
        print(f"JSON: {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Rewrites a checkout so that everything a user sees says MONAD.

Run it on a clean checkout right before building a release:

    python3 scripts/brand.py            # rewrite the tree in place
    python3 scripts/brand.py --check    # only report what would change

The repository itself keeps upstream's names. That is deliberate: upstream changes
its interface text every week, and a fork that had edited those hundreds of lines
would conflict with every merge and fail the tests it inherited (their snapshots
spell the names out). Doing the renaming as a build step keeps both intact. The
few things that cannot be done by renaming text (the provider, the logo, the
sign-in) are ordinary source changes and are not this script's business.

What it changes:

1. The command and the settings folder: `codex` becomes `monad`, `~/.codex`
   becomes `~/.monad`. These are exact edits, listed in EDITS below. If upstream
   has changed one of those lines the script stops, so a release never ships with
   half of them applied.
2. Interface text: string literals in the crates that draw the interface, the
   help text of the command line (doc comments on its option structs), and the
   start-up tips. Test code is left alone.

It does not touch what the program says to the model, file formats, configuration
keys, environment variables or the per-project `.codex` folder, so existing
projects and settings keep working.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

PRODUCT = "MONAD"
COMMAND = "monad"
HOME_DIR = ".monad"

# Exact edits: (file, text that must occur exactly once, replacement).
EDITS = [
    ("codex-rs/cli/Cargo.toml", '[[bin]]\nname = "codex"\n', f'[[bin]]\nname = "{COMMAND}"\n'),
    ("codex-rs/cli/Cargo.toml", 'default-run = "codex"\n', f'default-run = "{COMMAND}"\n'),
    # `name` is what `--version` prints; without it clap uses the package name, codex-cli.
    ("codex-rs/cli/src/main.rs", 'bin_name = "codex",', f'name = "{COMMAND}",\n    bin_name = "{COMMAND}",'),
    (
        "codex-rs/cli/src/main.rs",
        'override_usage = "codex [OPTIONS] [PROMPT]\\n       codex [OPTIONS] <COMMAND> [ARGS]"',
        f'override_usage = "{COMMAND} [OPTIONS] [PROMPT]\\n       {COMMAND} [OPTIONS] <COMMAND> [ARGS]"',
    ),
    ("codex-rs/utils/home-dir/src/lib.rs", 'p.push(".codex");', f'p.push("{HOME_DIR}");'),
]

# Crates whose string literals are interface text.
TEXT_DIRS = [
    "codex-rs/tui/src",
    "codex-rs/cli/src",
    "codex-rs/exec/src",
    "codex-rs/utils/cli/src",
]
# Single files outside those crates with messages the user reads.
TEXT_FILES = [
    "codex-rs/protocol/src/error.rs",
    "codex-rs/sandboxing/src/bwrap.rs",
    "codex-rs/core/src/config/permissions.rs",
    "codex-rs/core/src/session_rollout_init_error.rs",
    "codex-rs/core/src/tasks/mod.rs",
    "codex-rs/core/src/unified_exec/process_manager.rs",
    "codex-rs/config/src/strict_config.rs",
    # The name under which credentials are kept in the system keyring. Renamed so that
    # this program and an installed Codex never read each other's sign-in.
    "codex-rs/login/src/auth/storage.rs",
]
# Files whose doc comments become `--help` text.
HELP_FILES = [
    "codex-rs/cli/src/main.rs",
    "codex-rs/tui/src/cli.rs",
    "codex-rs/exec/src/cli.rs",
    "codex-rs/utils/cli/src/shared_options.rs",
    "codex-rs/utils/cli/src/config_override.rs",
]
# Plain text shown to the user as is.
PLAIN_FILES = [
    "codex-rs/tui/assets/tooltips.txt",
]


def rename_text(text: str) -> str:
    """Renames the product inside one piece of interface text."""
    if not re.search(r"\s", text):
        # One word. On its own the name is a label ("Codex"); as part of something
        # longer it is a file name, an address or an identifier ("Codex.app",
        # ".../Codex.dmg", "OpenAI.Codex") that other programs must still recognise.
        return PRODUCT if text == "Codex" else text
    # Prose: the name, a command the reader is told to type, the settings folder.
    text = text.replace("OpenAI Codex", PRODUCT).replace("Codex CLI", PRODUCT)
    # ...but not where it is part of a file name or path inside the sentence ("Codex.app").
    text = re.sub(r"\bCodex\b(?!\.\w|[/\\])", PRODUCT, text)
    text = text.replace("~/.codex", f"~/{HOME_DIR}")
    text = re.sub(r"(?<![\w./@$-])codex(?=[ `'\")]|$)", COMMAND, text)
    return text


def rename_literal(token: str) -> str:
    """Renames the product inside a string literal, quotes and all."""
    start = token.index('"') + 1
    end = token.rindex('"')
    return token[:start] + rename_text(token[start:end]) + token[end:]


def is_test_path(path: Path) -> bool:
    name = path.name
    return (
        name.endswith("_tests.rs")
        or name in ("tests.rs", "test_support.rs")
        or "tests" in path.parts
        or "snapshots" in path.parts
    )


def rewrite_rust(source: str, help_text: bool) -> tuple[str, int]:
    """Renames the product in string literals (and, for `help_text`, doc comments).

    Walks the source just closely enough to know what is a string, a comment or
    code, and to skip `#[cfg(test)] mod … { … }` bodies.
    """
    out: list[str] = []
    changed = 0
    i, n = 0, len(source)
    skip_until_depth: int | None = None  # brace depth at which a test module ends
    depth = 0
    pending_test_attr = False  # saw #[cfg(test)], waiting to see what it is on

    def compared(end: int) -> bool:
        """Whether the literal ending at `end` is matched against other text rather than
        shown. Such text may come from a crate this script leaves alone, so it must not change."""
        before = "".join(out)[-24:].rstrip()
        after = source[end : end + 8].lstrip()
        return (
            before.endswith(("==", "!=", "contains(", "starts_with(", "ends_with(", "strip_prefix(",
                             "strip_suffix(", "find(", "split(", "split_once(", "matches!(", "|"))
            or after.startswith(("=>", "|", "==", "!="))
        )

    def emit(original: str, kind: str) -> None:
        nonlocal changed
        in_tests = skip_until_depth is not None
        if in_tests or kind == "other" or (kind == "doc" and not help_text):
            out.append(original)
            return
        new = rename_literal(original) if kind == "string" else rename_text(original)
        if new != original and kind == "string" and compared(i + len(original)):
            new = original
        if new != original:
            changed += 1
        out.append(new)

    while i < n:
        c = source[i]
        two = source[i : i + 2]
        if two == "//":
            end = source.find("\n", i)
            end = n if end == -1 else end
            comment = source[i:end]
            is_doc = comment.startswith("///") or comment.startswith("//!")
            emit(comment, "doc" if is_doc else "other")
            i = end
        elif two == "/*":
            level, j = 1, i + 2
            while j < n and level:
                if source[j : j + 2] == "/*":
                    level, j = level + 1, j + 2
                elif source[j : j + 2] == "*/":
                    level, j = level - 1, j + 2
                else:
                    j += 1
            emit(source[i:j], "other")
            i = j
        elif c == '"':
            j = i + 1
            while j < n and source[j] != '"':
                j += 2 if source[j] == "\\" else 1
            emit(source[i : j + 1], "string")
            i = j + 1
        elif c == "r" and re.match(r'r#*"', source[i : i + 12]) and not re.search(r"[A-Za-z0-9_]$", source[max(0, i - 2) : i].removesuffix("b")):
            hashes = len(re.match(r"r(#*)", source[i:]).group(1))
            close = '"' + "#" * hashes
            end = source.find(close, i + 2 + hashes)
            end = n if end == -1 else end + len(close)
            emit(source[i:end], "string")
            i = end
        elif c == "'":
            # A character literal ('a', '\n', '\u{1F600}') or a lifetime ('a).
            m = re.match(r"'(\\.[^']*|[^'\\])'", source[i : i + 16])
            if m:
                out.append(m.group(0))
                i += len(m.group(0))
            else:
                out.append(c)
                i += 1
        else:
            if c == "#" and re.match(r"#\[cfg\((test|all\(test)\b", source[i : i + 20]):
                pending_test_attr = True
            elif c == "{":
                depth += 1
                if pending_test_attr and skip_until_depth is None:
                    # The item under #[cfg(test)] has a body: everything in it is test code.
                    skip_until_depth = depth - 1
                pending_test_attr = False
            elif c == "}":
                depth -= 1
                if skip_until_depth is not None and depth == skip_until_depth:
                    skip_until_depth = None
            elif c == ";" and pending_test_attr:
                pending_test_attr = False  # `#[cfg(test)] mod tests;` or a test-only `use`
            out.append(c)
            i += 1
    return "".join(out), changed


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--check", action="store_true", help="report what would change, write nothing")
    parser.add_argument("--verbose", action="store_true", help="list every file with its number of changes")
    args = parser.parse_args()

    # Work out every change first, so a failed exact edit leaves the tree untouched.
    new_contents: dict[Path, str] = {}
    counts: dict[Path, int] = {}

    def current(path: Path) -> str:
        return new_contents.get(path, path.read_text(encoding="utf-8"))

    problems = []
    for rel, old, new in EDITS:
        path = ROOT / rel
        text = current(path)
        if new in text and old not in text:
            continue  # already applied
        if text.count(old) != 1:
            problems.append(f"{rel}: expected exactly one {old!r}, found {text.count(old)}")
            continue
        new_contents[path] = text.replace(old, new)
        counts[path] = counts.get(path, 0) + 1
    if problems:
        print("These lines are not where this script expects them. Upstream has probably", file=sys.stderr)
        print("changed them; update EDITS in scripts/brand.py to match.\n", file=sys.stderr)
        for problem in problems:
            print("  " + problem, file=sys.stderr)
        return 1

    rust_files = [ROOT / f for f in TEXT_FILES]
    for directory in TEXT_DIRS:
        rust_files += sorted((ROOT / directory).rglob("*.rs"))
    help_files = {ROOT / f for f in HELP_FILES}
    for path in rust_files:
        if is_test_path(path.relative_to(ROOT)):
            continue
        text = current(path)
        rewritten, changed = rewrite_rust(text, help_text=path in help_files)
        if changed:
            new_contents[path] = rewritten
            counts[path] = counts.get(path, 0) + changed
    for rel in PLAIN_FILES:
        path = ROOT / rel
        text = current(path)
        rewritten = "\n".join(rename_text(line) for line in text.split("\n"))
        if rewritten != text:
            new_contents[path] = rewritten
            counts[path] = counts.get(path, 0) + sum(a != b for a, b in zip(text.split("\n"), rewritten.split("\n")))

    if not args.check:
        for path, text in new_contents.items():
            path.write_text(text, encoding="utf-8")
    if args.verbose:
        for path in sorted(counts):
            print(f"{counts[path]:5}  {path.relative_to(ROOT)}")
    verb = "would change" if args.check else "changed"
    print(f"{verb} {sum(counts.values())} places in {len(counts)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())

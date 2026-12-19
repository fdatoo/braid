"""Recognize Braid's source-level Rust and TypeScript test declarations.

This is a lexical check, not a Rust compiler or a JS test runner. In
particular it does not expand general macros, resolve imports, evaluate
feature flags or execute registration code.
"""

import re

RUST_TOKEN = re.compile(
    r'//[^\n]*|/\*|(?:br|cr|r)(?P<hashes>\#*)"'
    r'|"(?:\\[\s\S]|[^"\\])*"|\'(?:\\(?:u\{[0-9a-fA-F_]+\}|x..|.)|[^\'\\\n])\''
    r'|\w+|::|\S'
)
TS_TOKEN = re.compile(r'//[^\n]*|/\*[\s\S]*?(?:\*/|\Z)|"(?:\\[\s\S]|[^"\\])*"'
                      r"|'(?:\\[\s\S]|[^'\\])*'|[\w$]+|=>|\?\.|\S")
TS_REGEX = re.compile(r"/(?:\\[^\n]|\[(?:\\[^\n]|[^\\\]\n])*\]|[^/\\[\n])+/[a-z]*")
TS_TEMPLATE_SPECIAL = re.compile(r"\\[\s\S]|`|\$\{")
TS_REGEX_START = {"(", "[", "{", ",", ";", ":", "=", "=>", "!", "?", "return", "throw",
                  "case", "yield", "await", "void", "typeof", "delete", "in", "of",
                  "&", "|", "^", "+", "-", "*", "%", "~"}
RUST_BLOCK = re.compile(r"/\*|\*/")
RUST_TAG = re.compile(r"([a-z]{2})_(\d+)(?:_\w*)?$")
TS_TAG = re.compile(r"""["'`]\[([A-Z]{2}-\d+)\]""")
CLOSE = {")": "(", "]": "[", "}": "{"}


def _rust_tokens(text):
    pos = 0
    while match := RUST_TOKEN.search(text, pos):
        value = match[0]
        start, pos = match.span()
        if value.startswith("//"):
            continue
        if value == "/*":
            depth = 1
            for marker in RUST_BLOCK.finditer(text, pos):
                depth += 1 if marker[0] == "/*" else -1
                if not depth:
                    pos = marker.end()
                    break
            else:
                break
            continue
        if match["hashes"] is not None:
            end = '"' + match["hashes"]
            close = text.find(end, pos)
            pos = len(text) if close < 0 else close + len(end)
            value = text[start:pos]
        yield value, start


def _ts_tokens(text, pos=0, interpolation=False):
    tokens = []
    depth = 0
    while match := TS_TOKEN.search(text, pos):
        value = match[0]
        start, pos = match.span()
        if value.startswith(("//", "/*")):
            continue
        if value == "`":
            pos = _template_end(text, pos)
            value = text[start:pos]
        elif value == "/" and (not tokens or tokens[-1][0] in TS_REGEX_START):
            if literal := TS_REGEX.match(text, start):
                pos = literal.end()
                value = literal[0]
        if interpolation:
            if value == "}" and depth == 0:
                return tokens, pos
            depth += (value == "{") - (value == "}")
        tokens.append((value, start))
    return tokens, len(text)


def _template_end(text, pos):
    while marker := TS_TEMPLATE_SPECIAL.search(text, pos):
        pos = marker.end()
        if marker[0] == "`":
            return pos
        if marker[0] == "${":
            _, pos = _ts_tokens(text, pos, interpolation=True)
    return len(text)


def _groups(values):
    """Map opening delimiters to their matching closing index."""
    stack = []
    groups = {}
    for i, value in enumerate(values):
        if value in CLOSE.values():
            stack.append((value, i))
        elif value in CLOSE and stack and stack[-1][0] == CLOSE[value]:
            _, start = stack.pop()
            groups[start] = i
    return groups


def _rust_disabled(attrs):
    for attr in attrs:
        if attr[0] == "ignore" or attr in (
            ["cfg", "(", "any", "(", ")", ")"],
            ["cfg", "(", "not", "(", "test", ")", ")"],
        ):
            return True
        if attr[0] == "cfg_attr" and "ignore" in attr:
            # Do not count a test that may be ignored under a Cargo profile.
            return True
    return False


def scan_rust(text):
    tokens = list(_rust_tokens(text))
    values = [value for value, _ in tokens]
    groups = _groups(values)

    def items(i, end):
        while i < end:
            attrs = []
            while values[i:i + 1] == ["#"]:
                inner = values[i + 1:i + 2] == ["!"]
                opening = i + (2 if inner else 1)
                if opening not in groups or values[opening] != "[":
                    break
                close = groups[opening]
                attr = values[opening + 1:close]
                if attr:
                    if inner and _rust_disabled([attr]):
                        return
                    if not inner:
                        attrs.append(attr)
                i = close + 1
            if i >= end:
                return

            if values[i] == "pub":
                i += 1
                if values[i:i + 1] == ["("]:
                    i = groups.get(i, i) + 1
            while values[i:i + 1] in (["async"], ["unsafe"], ["const"]):
                i += 1

            if values[i:i + 2] == ["proptest", "::"]:
                i += 2
            if values[i:i + 1] == ["fn"] and values[i + 2:i + 3] == ["("]:
                name = values[i + 1]
                body = groups.get(i + 2, i + 2) + 1
                while body < end and values[body] not in {"{", ";"}:
                    body = groups.get(body, body) + 1
                if values[body:body + 1] == ["{"] and (
                    tag := RUST_TAG.fullmatch(name)
                ) and not _rust_disabled(attrs) and any(
                    attr in (["test"], ["tokio", "::", "test"])
                    or attr[:4] == ["tokio", "::", "test", "("]
                    for attr in attrs
                ):
                    yield f"{tag[1].upper()}-{tag[2]}", tokens[i][1], name
                i = groups.get(body, body) + 1
            elif values[i:i + 1] == ["mod"] and values[i + 2:i + 3] == ["{"]:
                opening = i + 2
                if opening in groups and not _rust_disabled(attrs):
                    yield from items(opening + 1, groups[opening])
                i = groups.get(opening, opening) + 1
            elif values[i:i + 2] == ["proptest", "!"] and i + 2 in groups:
                opening = i + 2
                if not _rust_disabled(attrs):
                    yield from items(opening + 1, groups[opening])
                i = groups[opening] + 1
            else:
                # Function bodies and other macro token trees are not test item lists.
                i = groups.get(i, i) + 1

    yield from items(0, len(values))


def _ts_call(values, groups, start):
    """Return (member chain, title-call opening, table is empty), if present."""
    members = []
    pos = start + 1
    while values[pos:pos + 1] == ["."] and pos + 1 < len(values):
        members.append(values[pos + 1])
        pos += 2
    if pos not in groups or values[pos] != "(":
        return None
    empty_table = False
    if members and members[-1] in {"each", "runIf", "skipIf"}:
        empty_table = values[pos + 1:groups[pos]] in ([], ["[", "]"])
        pos = groups[pos] + 1
        if pos not in groups or values[pos] != "(":
            return None
    return members, pos, empty_table


def _ts_leading_skip(values, groups, opening):
    """Recognize a Playwright callback that starts with a static skip."""
    pos = opening + 1
    while pos < groups[opening]:
        if values[pos:pos + 2] == ["=>", "{"]:
            first = pos + 2
            if (values[first:first + 2] == ["test", "."]
                    and values[first + 2:first + 3] in (["skip"], ["fixme"])
                    and values[first + 3:first + 4] == ["("]):
                return values[first + 4:first + 5] == [")"] or (
                    values[first + 4:first + 5] == ["true"]
                    and values[first + 5:first + 6] in ([")"], [","])
                )
            return False
        pos = groups.get(pos, pos) + 1
    return False


def scan_typescript(text):
    tokens, _ = _ts_tokens(text)
    values = [value for value, _ in tokens]
    groups = _groups(values)
    enabled = ([], ["only"], ["each"], ["only", "each"])
    playwright_suites = (["serial"], ["parallel"], ["serial", "only"], ["parallel", "only"])
    pos = 0
    while pos < len(values):
        start = pos
        pos += 1
        api = values[start]
        if api not in {"test", "it", "describe"} or (start and values[start - 1] in {".", "?."}):
            continue
        call = _ts_call(values, groups, start)
        if call is None:
            continue
        members, opening, empty_table = call
        playwright_suite = api == "test" and members[:1] == ["describe"]
        suite = api == "describe" or playwright_suite
        modifiers = members[1:] if playwright_suite else members
        supported = enabled + playwright_suites if playwright_suite else enabled
        if modifiers not in supported or empty_table or _ts_leading_skip(values, groups, opening):
            # Skip children of disabled suites as well as the skipped call itself.
            pos = groups[opening] + 1
            continue
        if suite:
            continue
        closing = groups[opening]
        if opening + 3 < closing and values[opening + 2] == ",":
            if tag := TS_TAG.match(values[opening + 1]):
                yield tag[1], tokens[start][1], tag[1]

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
TLA_BLOCK = re.compile(r"\(\*|\*\)")
TLA_TOKEN = re.compile(r'\\\*[^\n]*|\(\*|"(?:\\[\s\S]|[^"\\])*"|\S')
RUST_TAG = re.compile(r"([a-z]{2})_(\d+)(?:_\w*)?$")
TS_TAG = re.compile(r"""["'`]\[([A-Z]{2}-\d+)\]""")
TS_NAME = re.compile(r"[^\W\d][\w$]*|\$[\w$]*")
CLOSE = {")": "(", "]": "[", "}": "{"}


def _block_end(text, pos, opening, markers):
    depth = 1
    for marker in markers.finditer(text, pos):
        depth += 1 if marker[0] == opening else -1
        if not depth:
            return marker.end()
    return len(text)


def _rust_tokens(text, comments):
    pos = 0
    while match := RUST_TOKEN.search(text, pos):
        value = match[0]
        start, pos = match.span()
        if value.startswith("//"):
            comments.append((start, pos))
            continue
        if value == "/*":
            pos = _block_end(text, pos, "/*", RUST_BLOCK)
            comments.append((start, pos))
            continue
        if match["hashes"] is not None:
            end = '"' + match["hashes"]
            close = text.find(end, pos)
            pos = len(text) if close < 0 else close + len(end)
            value = text[start:pos]
        yield value, start


def _ts_tokens(text, comments, pos=0, interpolation=False):
    tokens = []
    depth = 0
    while match := TS_TOKEN.search(text, pos):
        value = match[0]
        start, pos = match.span()
        if value.startswith(("//", "/*")):
            comments.append((start, pos))
            continue
        if value == "`":
            pos = _template_end(text, pos, comments)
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


def _template_end(text, pos, comments):
    while marker := TS_TEMPLATE_SPECIAL.search(text, pos):
        pos = marker.end()
        if marker[0] == "`":
            return pos
        if marker[0] == "${":
            _, pos = _ts_tokens(text, comments, pos, interpolation=True)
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


def tla_comments(text):
    pos = 0
    while match := TLA_TOKEN.search(text, pos):
        start, pos = match.span()
        if match[0] == "(*":
            pos = _block_end(text, pos, "(*", TLA_BLOCK)
            yield start, pos
        elif match[0].startswith(r"\*"):
            yield start, pos


def _meta_args(tokens):
    """Split the top-level arguments of a Rust attribute or cfg predicate."""
    if tokens[1:2] != ["("] or tokens[-1:] != [")"]:
        return
    groups = _groups(tokens)
    start = pos = 2
    while pos < len(tokens) - 1:
        if tokens[pos] == ",":
            yield tokens[start:pos]
            start = pos + 1
        pos = groups.get(pos, pos) + 1
    if start < pos:
        yield tokens[start:pos]


def _cfg_value(tokens):
    """Evaluate only predicates known in a normal test build."""
    if tokens == ["test"]:
        return True
    if not tokens or tokens[1:2] != ["("]:
        return None
    args = [_cfg_value(arg) for arg in _meta_args(tokens)]
    if tokens[0] == "all":
        return False if False in args else None if None in args else True
    if tokens[0] == "any":
        return True if True in args else None if None in args else False
    if tokens[0] == "not" and len(args) == 1 and args[0] is not None:
        return not args[0]
    return None


def _rust_disabled(attrs):
    for attr in attrs:
        if not attr:
            continue
        if attr[0] == "ignore":
            return True
        if attr[0] == "cfg":
            args = list(_meta_args(attr))
            if len(args) != 1 or _cfg_value(args[0]) is not True:
                return True
        if attr[0] == "cfg_attr":
            args = list(_meta_args(attr))
            if args and _cfg_value(args[0]) is not False and _rust_disabled(args[1:]):
                return True
    return False


def _module_paths(name, attrs, module_dir, path_base):
    for attr in attrs:
        if len(attr) == 3 and attr[:2] == ["path", "="] and re.fullmatch(r'"[^"\\]+"', attr[2]):
            return (path_base / attr[2][1:-1],)
    return (module_dir / f"{name}.rs", module_dir / name / "mod.rs")


def scan_rust(text, path, comments, modules):
    """Yield test tags and record named file-module edges with their cfg state."""
    tokens = list(_rust_tokens(text, comments))
    values = [value for value, _ in tokens]
    groups = _groups(values)

    def items(i, end, enabled, module_dir, path_base):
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
                    if inner:
                        enabled = enabled and not _rust_disabled([attr])
                    else:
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

            active = enabled and not _rust_disabled(attrs)
            if values[i:i + 2] == ["proptest", "::"]:
                i += 2
            if values[i:i + 1] == ["fn"] and values[i + 2:i + 3] == ["("]:
                name = values[i + 1]
                body = groups.get(i + 2, i + 2) + 1
                while body < end and values[body] not in {"{", ";"}:
                    body = groups.get(body, body) + 1
                if values[body:body + 1] == ["{"] and (
                    tag := RUST_TAG.fullmatch(name)
                ) and active and any(
                    attr in (["test"], ["tokio", "::", "test"])
                    or attr[:4] == ["tokio", "::", "test", "("]
                    for attr in attrs
                ):
                    yield f"{tag[1].upper()}-{tag[2]}", tokens[i][1], name
                i = groups.get(body, body) + 1
            elif values[i:i + 1] == ["mod"] and values[i + 2:i + 3] in (["{"], [";"]):
                opening = i + 2
                name = values[i + 1]
                if values[opening] == ";":
                    modules.extend((target.resolve(), active)
                                   for target in _module_paths(name, attrs, module_dir, path_base))
                elif opening in groups:
                    child_dir = module_dir / name
                    yield from items(opening + 1, groups[opening], active, child_dir, child_dir)
                i = groups.get(opening, opening) + 1
            elif values[i:i + 2] == ["proptest", "!"] and i + 2 in groups:
                opening = i + 2
                if active:
                    yield from items(opening + 1, groups[opening], active, module_dir, path_base)
                i = groups[opening] + 1
            else:
                # Function bodies and other macro token trees are not test item lists.
                i = groups.get(i, i) + 1

    root_file = path.name in {"lib.rs", "main.rs", "mod.rs"} or path.parent.name in {
        "tests", "examples", "benches", "bin",
    }
    module_dir = path.parent if root_file else path.with_suffix("")
    yield from items(0, len(values), True, module_dir, path.parent)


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


def _ts_callback_body(values, groups, pos, end):
    """Find the body of an inline function argument, not a value or call."""
    if pos >= end:
        return None
    if values[pos] == "{" and pos in groups:
        # Playwright can put an object of details before the callback.
        comma = groups[pos] + 1
        if values[comma:comma + 1] != [","]:
            return None
        pos = comma + 1
    if values[pos:pos + 1] == ["async"] and values[pos + 1:pos + 2] != ["=>"]:
        pos += 1
    function = values[pos:pos + 1] == ["function"]
    if function:
        pos += 1
    if pos >= end:
        return None
    if function and TS_NAME.fullmatch(values[pos]):
        pos += 1
    if values[pos:pos + 1] == ["("] and pos in groups:
        pos = groups[pos] + 1
    elif not function and pos < end and TS_NAME.fullmatch(values[pos]):
        pos += 1
    else:
        return None
    if not function:
        if values[pos:pos + 1] != ["=>"]:
            return None
        pos += 1
    if pos >= end or values[pos] in {",", ";"}:
        return None
    if values[pos] == "{":
        after = groups.get(pos, end) + 1
        return pos if after == end or values[after:after + 1] == [","] else None
    return None if function else pos


def _ts_leading_skip(values, body):
    """Recognize a Playwright callback that starts with a static skip."""
    if body is None or values[body] != "{":
        return False
    first = body + 1
    return (values[first:first + 2] == ["test", "."]
            and values[first + 2:first + 3] in (["skip"], ["fixme"])
            and values[first + 3:first + 4] == ["("]
            and (values[first + 4:first + 5] == [")"] or (
                values[first + 4:first + 5] == ["true"]
                and values[first + 5:first + 6] in ([")"], [","])
            )))


def scan_typescript(text, comments, *, jsx=False):
    tokens, _ = _ts_tokens(text, comments)
    if jsx and tokens:
        # JSX child text can resemble comments. Only the file header is
        # unambiguous without a JSX parser.
        comments[:] = [(start, end) for start, end in comments if end <= tokens[0][1]]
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
        closing = groups[opening]
        title = opening + 1
        if suite:
            body = _ts_callback_body(values, groups, title, closing)
            if body is None:
                pos = title
                while pos < closing and values[pos] != ",":
                    pos = groups.get(pos, pos) + 1
                body = _ts_callback_body(values, groups, pos + 1, closing)
        elif values[title + 1:title + 2] == [","]:
            body = _ts_callback_body(values, groups, title + 2, closing)
        else:
            body = None
        if modifiers not in supported or empty_table or _ts_leading_skip(values, body):
            # Skip children of disabled suites as well as the skipped call itself.
            pos = groups[opening] + 1
            continue
        if suite:
            continue
        if body is not None:
            if tag := TS_TAG.match(values[title]):
                yield tag[1], tokens[start][1], tag[1]

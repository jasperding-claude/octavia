import ast
import bisect
import io
import re
import subprocess
import sys
import tokenize
from pathlib import Path

SLASH = set("rs dart cs js mjs kt kts swift h c cc cpp proto wit".split())
HASH = set("sh py yml yaml toml properties".split())
SPECIAL = {".gitignore": "gitignore", ".shellcheckrc": "shellcheck", "CMakeLists.txt": "cmake"}
GENERATED = re.compile(r"(^|/)(generated_plugin_registrant\.(h|cc)|GeneratedPluginRegistrant\.(swift|java|kt))$")


def language(path):
    if path.name.startswith("Dockerfile"):
        return "docker"
    if path.name in SPECIAL:
        return SPECIAL[path.name]
    suffix = path.suffix[1:]
    if suffix in SLASH | HASH:
        return suffix


def python_comments(source):
    for token in tokenize.generate_tokens(io.StringIO(source).readline):
        if token.type != tokenize.COMMENT:
            continue
        if token.start == (1, 0) and token.string.startswith("#!"):
            continue
        if re.fullmatch(r"# type: ignore(?:\[[\w, -]+\])?\s*", token.string):
            continue
        yield token.start[0]
    tree = ast.parse(source)
    for node in ast.walk(tree):
        if isinstance(node, (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)):
            if ast.get_docstring(node, clean=False) is not None:
                yield node.body[0].lineno


def slash_comments(source, lang):
    lines = [i for i, ch in enumerate(source) if ch == "\n"]
    size = len(source)
    nested = lang in {"rs", "kt", "kts", "swift", "dart", "wit"}
    js = lang in {"js", "mjs"}
    rust_char = re.compile(r"'(?:[^'\\\n]|\\(?:x[\da-fA-F]{2}|u\{[\da-fA-F_]+\}|.))'")
    rust_raw = re.compile(r'(?:b|c)?r(#*)"')
    cpp_raw = re.compile(r'R"([^\s()]{0,16})\(')

    def after(marker, start):
        pos = source.find(marker, start)
        return size if pos < 0 else pos + len(marker)

    def string(i, quote, raw=False, interpolation="", doubled=False):
        while i < size:
            if doubled and source.startswith(quote * 2, i):
                i += 2
            elif source.startswith(quote, i):
                return i + len(quote)
            elif not raw and source[i] == "\\":
                i += 2
            elif interpolation == "{" and source.startswith("{{", i):
                i += 2
            elif interpolation and source.startswith(interpolation, i):
                i = yield from code(i + len(interpolation), depth=1)
            else:
                i += 1
        return size

    def code(i, depth=0):
        while i < size:
            ch = source[i]
            if source.startswith("//", i):
                end = after("\n", i)
                if lang != "dart" or not re.match(r"// ignore(?:_for_file)?:\s*\w", source[i:end]):
                    yield bisect.bisect_left(lines, i) + 1
                i = end
            elif source.startswith("/*", i):
                level = 1
                yield bisect.bisect_left(lines, i) + 1
                i += 2
                while level and i < size:
                    if source.startswith("*/", i):
                        level -= 1
                        i += 2
                    elif nested and source.startswith("/*", i):
                        yield bisect.bisect_left(lines, i) + 1
                        level += 1
                        i += 2
                    else:
                        i += 1
            elif lang == "rs" and ch == "'":
                char = rust_char.match(source, i)
                i = char.end() if char else i + 1
            elif lang == "rs" and ch in "bcr" and (match := rust_raw.match(source, i)):
                i = after('"' + match[1], match.end())
            elif lang in {"h", "cc", "cpp"} and ch == "R" and (match := cpp_raw.match(source, i)):
                i = after(")" + match[1] + '"', match.end())
            elif js and ch == "`":
                i = yield from string(i + 1, ch, interpolation="${")
            elif ch in "'\"":
                prefix = source[max(0, i - 2):i]
                verbatim = lang == "cs" and prefix.endswith(("@", "@$"))
                triple = lang in {"dart", "kt", "kts", "swift", "cs"} and source.startswith(ch * 3, i)
                raw = (lang == "dart" and prefix.endswith("r")) or verbatim
                interpolation = ""
                if lang in {"dart", "kt", "kts"} and not raw:
                    interpolation = "${"
                if lang == "cs" and prefix.endswith(("$", "$@")):
                    interpolation = "{"
                quote = ch * (3 if triple else 1)
                i = yield from string(i + len(quote), quote, raw or (triple and lang != "dart"),
                                      interpolation, verbatim)
            else:
                if depth:
                    depth += (ch == "{") - (ch == "}")
                    if not depth:
                        return i + 1
                i += 1
        return size

    yield from code(0)


def shell_comments(source, docker=False):
    heredocs = []
    quote = ""
    delimiter = re.compile(r"""<<(-?)\s*(?:'([^']+)'|"([^"]+)"|\\?([\w.-]+))""")
    for n, line in enumerate(source.splitlines(), 1):
        if heredocs:
            end, tabs = heredocs[0]
            if (line.lstrip("\t") if tabs else line) == end:
                heredocs.pop(0)
            continue
        if n == 1 and line.startswith("#!") and not docker:
            continue
        if docker and line.lstrip().startswith("#"):
            if not re.match(r"\s*# syntax=\S+", line):
                yield n
            continue
        i = 0
        while i < len(line):
            ch = line[i]
            if ch == "\\" and quote != "'":
                i += 2
                continue
            if quote:
                if ch == quote:
                    quote = ""
            elif ch in "'\"":
                quote = ch
            elif ch == "#" and not docker and (i == 0 or line[i-1] in " \t;|&()<>"):
                if not re.match(r"# shellcheck\s+\w+=", line[i:]):
                    yield n
                break
            elif ch == "<" and not line.startswith("<", max(0, i-1), i) and (m := delimiter.match(line, i)):
                heredocs.append((m[2] or m[3] or m[4], bool(m[1])))
                i = m.end()
                continue
            i += 1


def run_block(lines, first):
    for offset in shell_comments("\n".join(lines)):
        yield first + offset - 1


def config_comments(source, lang):
    yaml = lang in {"yml", "yaml"}
    quote = ""
    block_indent = None
    block_shell = False
    block_lines = []
    block_first = 0
    for n, line in enumerate(source.splitlines(), 1):
        if lang in {"gitignore", "properties", "shellcheck"}:
            if (line if lang == "gitignore" else line.lstrip()).startswith("#"):
                yield n
            continue
        indent = len(line) - len(line.lstrip())
        if block_indent is not None:
            if not line.strip() or indent > block_indent:
                if block_shell:
                    if not block_lines:
                        block_first = n
                    block_lines.append(line)
                continue
            block_indent = None
            if block_shell:
                yield from run_block(block_lines, block_first)
        i = 0
        while i < len(line):
            ch = line[i]
            if quote:
                if yaml and quote == "'" and line.startswith("''", i):
                    i += 2
                    continue
                if line.startswith(quote, i):
                    i += len(quote)
                    quote = ""
                    continue
                if ch == "\\" and quote.startswith('"'):
                    i += 2
                    continue
            elif ch == "#" and (not yaml or not i or line[i-1].isspace()):
                yield n
                break
            elif yaml and ch in "|>" and re.fullmatch(r"[|>][+\-1-9]*\s*(?:#.*)?", line[i:]):
                block_indent = indent
                block_shell = bool(re.match(r"\s*(?:-\s+)?run:\s*$", line[:i]))
                block_lines = []
            elif ch in "'\"" and (not yaml or not i or line[i-1] in " \t[{,:"):
                quote = ch * 3 if lang == "toml" and line.startswith(ch * 3, i) else ch
                i += len(quote)
                continue
            elif lang == "cmake" and ch == "\\":
                i += 2
                continue
            i += 1
    if block_indent is not None and block_shell:
        yield from run_block(block_lines, block_first)


def comments(source, lang):
    if lang in SLASH:
        return slash_comments(source, lang)
    if lang == "py":
        return sorted(python_comments(source))
    if lang in {"sh", "docker"}:
        return shell_comments(source, lang == "docker")
    return config_comments(source, lang)


def main():
    failed = False
    files = subprocess.check_output(["git", "ls-files", "-z"]).decode().split("\0")
    for name in files:
        path = Path(name)
        lang = language(path)
        if not lang or name.startswith("poc/") or GENERATED.search(name) or not path.is_file():
            continue
        try:
            for number in comments(path.read_text(encoding="utf-8-sig"), lang):
                print(f"{name}:{number}: comment")
                failed = True
        except (SyntaxError, tokenize.TokenError, UnicodeError) as error:
            print(f"{name}: {error}", file=sys.stderr)
            failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())

"""Which of mutmut's mutants mypy refuses, as the `type_check_command` the Rust gate gives mutmut.

The gate has mutmut run this with `python -I -c` (python.rs) in mutants/, where the code with the mutants is. The
arguments are mypy's command line, starting with `mypy`, which mutmut looks for to tell how to read what this prints: a
JSON line for each error, as `mypy --output json` has it, with its `file`, absolute, `line`, `message` and `severity`.

mypy's own output is not given to mutmut as it is. mutmut fails on an error outside every mutant, and refuses each
mutant that has one, though the function may have had it before it was mutated, or have it only as one more copy of a
method: mypy takes an attribute annotated in `__init__` for defined again in each. So this prints the errors of those
mutants alone that have more of them than `<function>__mutmut_orig`, mutmut's copy of the function as it was. A mypy
that is missing, fails, or stops before it has checked everything refuses no mutant: this prints nothing.
"""

import ast
import json
import os
import re
import subprocess
import sys
from collections import defaultdict

ERROR = re.compile(r"(?P<path>.+?):(?P<line>\d+):(?:\d+:)? error: (?P<message>.*)")
COPY = re.compile(r".+__mutmut_(?:orig|\d+)")


def type_errors(command):
    """The errors mypy, run as `command`, finds: for each file, by its absolute path, each one's line and message."""
    try:
        # S603: the command is the gate's own, and no shell reads it.
        done = subprocess.run(command, check=False, capture_output=True, encoding="utf-8", errors="surrogateescape")  # noqa: S603
    except OSError:
        return {}
    # 0: no error; 1: errors; anything else: mypy could not check the files.
    if done.returncode not in (0, 1):
        return {}
    found = defaultdict(list)
    for printed in done.stdout.split("\n"):
        if error := ERROR.fullmatch(printed):
            found[os.path.abspath(error["path"])].append((int(error["line"]), error["message"]))
    return found


def refused(path, errors):
    """Those of `errors`, the lines and messages of the file at `path`, that are of a mutant mypy refuses."""
    with open(path, "rb") as source:
        tree = ast.parse(source.read())
    copies = [node for node in ast.walk(tree) if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef)]
    by_copy = {
        node.name: [(line, message) for line, message in errors if node.lineno <= line <= node.end_lineno]
        for node in copies
        if COPY.fullmatch(node.name)
    }
    out = []
    for name, mine in by_copy.items():
        original = by_copy.get(name.rpartition("__mutmut_")[0] + "__mutmut_orig")
        if original is not None and len(mine) > len(original):
            out.extend(mine)
    return out


lines = [
    json.dumps({"file": path, "line": line, "message": message, "severity": "error"})
    for path, errors in type_errors(sys.argv[1:]).items()
    for line, message in refused(path, errors)
]
print("".join(f"{line}\n" for line in lines), end="")

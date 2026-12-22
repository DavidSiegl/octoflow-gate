"""Which of mutmut's mutants mypy refuses, as the `type_check_command` the Rust gate gives mutmut.

The gate has mutmut run this with `python -I -c` (python.rs) in mutants/, where the code with the mutants is, below the
top of the tree's copy, where the code they are made from is. The arguments are mypy's command line, starting with
`mypy`, which mutmut looks for to tell how to read what this prints, and ending with `--` and the files to check, if
any. It prints a JSON line for each error, as `mypy --output json` has it, with its `file`, absolute, `line`, `message`
and `severity`.

mypy's own output is not given to mutmut as it is. mutmut fails on an error outside every mutant, and refuses each
mutant that has one, though the error may not be the mutation's: the function had it before, or mypy finds it only
because mutmut puts all the mutants of a method in one class, where an attribute annotated in `__init__` is defined
again in each, and one without an annotation has the type the first of them gives it. So this prints the errors of
those mutants alone that have more of them than `<function>__mutmut_orig`, mutmut's copy of the function as it was, and,
for a method, whose edit made to the module it comes from gives that module more errors too. A mypy that is missing,
fails, or stops before it has checked everything refuses no mutant: this prints nothing.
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


def read(path):
    """The bytes of the file at `path`."""
    with open(path, "rb") as source:
        return source.read()


def functions(tree):
    """The functions in `tree`, a module or a class, methods among them."""
    return [node for node in ast.walk(tree) if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef)]


def original(mutant):
    """The name of mutmut's copy, as it was, of the function that the mutant named `mutant` is of."""
    return mutant.rpartition("__mutmut_")[0] + "__mutmut_orig"


def is_method(mutant):
    """Whether the mutant named `mutant` is a method's, `xǁ<class>ǁ<method>__mutmut_<n>`."""
    return mutant.count("ǁ") == 2


class Module:
    """A module in mutants/, with the copies of its functions mutmut put into it, if any, and their type errors."""

    def __init__(self, path, errors):
        """Read the module at `path`, absolute, in which mypy finds `errors`, their lines and messages."""
        self.path = path
        self.source = read(path)
        self.copies = {f.name: f for f in functions(ast.parse(self.source)) if COPY.fullmatch(f.name)}
        self.errors = {
            name: [(line, message) for line, message in errors if copy.lineno <= line <= copy.end_lineno]
            for name, copy in self.copies.items()
        }

    def suspects(self):
        """The names of the mutants with more errors than the function they are of."""
        return [m for m in self.copies if original(m) in self.copies and self.has_more(m)]

    def has_more(self, mutant):
        """Whether mypy finds more errors in `mutant` than in the function it is of."""
        return len(self.errors[mutant]) > len(self.errors[original(mutant)])

    def unmutated(self):
        """The source mutmut made the module from."""
        return read(os.path.join(os.pardir, os.path.relpath(self.path)))

    def edited(self, mutant):
        """`unmutated` with the edit of `mutant`, a method's; None where the method is not found there."""
        source = self.unmutated()
        _, class_name, name = mutant.rpartition("__mutmut_")[0].split("ǁ")
        body = [ast.dump(statement) for statement in self.copies[original(mutant)].body]
        classes = [n for n in ast.parse(source).body if isinstance(n, ast.ClassDef) and n.name == class_name]
        for method in (f for c in classes for f in functions(c) if f.name == name):
            # An overload's or a property's other functions have the name too.
            if [ast.dump(statement) for statement in method.body] == body:
                copy = self.copies[mutant]
                lines = self.source.splitlines(keepends=True)[copy.lineno - 1 : copy.end_lineno]
                lines[0] = lines[0].replace(mutant.encode(), name.encode(), 1)
                whole = source.splitlines(keepends=True)
                whole[method.lineno - 1 : method.end_lineno] = lines
                return b"".join(whole)
        return None


def refused_in_place(command, suspects):
    """Those of `suspects`, each a Module and a method's mutant, whose edit gives the module it is made to more errors.

    mypy, run as `command`, checks the module with each edit, and without one, as files of their own beside the mutated
    module, so that their imports find what its do. The files are removed again.
    """
    written: list[str] = []

    def put(module, source):
        path = os.path.join(os.path.dirname(module.path), f"_octoflow_gate_edited_{len(written)}.py")
        written.append(path)
        with open(path, "wb") as file:
            file.write(source)
        return path

    try:
        unedited = {m: put(m, m.unmutated()) for m in dict.fromkeys(module for module, _ in suspects)}
        edited = {(m, mutant): put(m, source) for m, mutant in suspects if (source := m.edited(mutant)) is not None}
        found = type_errors([*command, *written]) if edited else {}
        count = {path: len(found.get(path, [])) for path in written}
        return {suspect for suspect, path in edited.items() if count[path] > count[unedited[suspect[0]]]}
    finally:
        for path in written:
            os.remove(path)


command = sys.argv[1:]
modules = [Module(path, errors) for path, errors in type_errors(command).items()]
suspects = [(module, mutant) for module in modules for mutant in module.suspects()]
in_place = refused_in_place(command, [(module, mutant) for module, mutant in suspects if is_method(mutant)])
lines = [
    json.dumps({"file": module.path, "line": line, "message": message, "severity": "error"})
    for module, mutant in suspects
    if not is_method(mutant) or (module, mutant) in in_place
    for line, message in module.errors[mutant]
]
print("".join(f"{line}\n" for line in lines), end="")

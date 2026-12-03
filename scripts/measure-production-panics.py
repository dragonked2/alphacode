#!/usr/bin/env python3
"""Measure source panic methods without compiling Rust.

Requires tree-sitter and tree-sitter-rust. The same parser counts a Git revision
and the working tree. Test-only paths and items excluded by cfg when test=false
are omitted. Other cfg conditions are conservatively considered potentially
production. Calls inside macro token trees are counted too; strings/comments
are never searched as code. This measures authored source, not macro expansion.
"""
from __future__ import annotations
import argparse
import collections
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tree_sitter
import tree_sitter_rust

PARSER = tree_sitter.Parser(tree_sitter.Language(tree_sitter_rust.language()))


def cfg_value(expression):
    expression = expression.strip()
    if expression == "test":
        return False
    match = re.fullmatch(r"(all|any|not)\s*\((.*)\)", expression, re.S)
    if not match:
        return None
    operation, body = match.groups()
    depth, quoted, escaped, start, parts = 0, False, False, 0, []
    for index, char in enumerate(body):
        if escaped:
            escaped = False
        elif char == "\\" and quoted:
            escaped = True
        elif char == '"':
            quoted = not quoted
        elif not quoted:
            if char == "(": depth += 1
            elif char == ")": depth -= 1
            elif char == "," and depth == 0:
                parts.append(body[start:index]); start = index + 1
    parts.append(body[start:])
    values = [cfg_value(part) for part in parts if part.strip()]
    if operation == "not":
        return None if len(values) != 1 or values[0] is None else not values[0]
    if operation == "all":
        return False if False in values else None if None in values else True
    return True if True in values else None if None in values else False


def test_only(attribute):
    text = attribute.decode("utf-8")
    if re.match(r"#\[\s*(?:tokio::)?test(?:\s*\(|\s*\])", text):
        return True
    match = re.fullmatch(r"#!?\[\s*cfg\s*\((.*)\)\s*\]", text, re.S)
    return bool(match and cfg_value(match[1]) is False)


def eligible(path):
    path = Path(path)
    return path.suffix == ".rs" and not any(
        part in ("test", "tests") or part.endswith("_tests") or part.startswith("test_")
        for part in path.parts
    ) and path.stem not in ("tests", "test") and not path.stem.endswith("_tests")


def sites(path, source):
    output = []
    def walk(node):
        pending = []
        for child in node.children:
            if child.type in ("attribute_item", "inner_attribute_item"):
                attribute = source[child.start_byte:child.end_byte]
                if child.type == "inner_attribute_item" and test_only(attribute):
                    return
                pending.append(attribute)
                continue
            if child.type in ("line_comment", "block_comment"):
                continue
            excluded = any(test_only(attribute) for attribute in pending)
            pending = []
            if excluded:
                continue
            if child.type == "call_expression":
                function = child.child_by_field_name("function")
                if function and function.type == "field_expression":
                    name = function.child_by_field_name("field")
                    if name and source[name.start_byte:name.end_byte] in (b"unwrap", b"expect"):
                        output.append((path, name.start_point.row + 1, source[name.start_byte:name.end_byte].decode()))
            if child.type == "token_tree":
                tokens = child.children
                for index, name in enumerate(tokens):
                    if source[name.start_byte:name.end_byte] in (b"unwrap", b"expect") and index > 0 and index + 1 < len(tokens):
                        previous, following = tokens[index - 1], tokens[index + 1]
                        if source[previous.start_byte:previous.end_byte] == b"." and following.type == "token_tree":
                            output.append((path, name.start_point.row + 1, source[name.start_byte:name.end_byte].decode()))
            walk(child)
    walk(PARSER.parse(source).root_node)
    return output


def measure(revision):
    output = []
    if revision:
        archive = subprocess.check_output(["git", "archive", revision, "src"])
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            for member in files:
                if member.isfile() and eligible(member.name):
                    stream = files.extractfile(member)
                    if stream is not None:
                        output.extend(sites(member.name, stream.read()))
    else:
        for path in sorted(Path("src").rglob("*.rs")):
            if eligible(path):
                output.extend(sites(path.as_posix(), path.read_bytes()))
    return sorted(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", default="HEAD", help="Git revision used for before count")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    before, after = measure(args.baseline), measure(None)
    if args.json:
        print(json.dumps({"baseline": args.baseline, "before": before, "after": after}, indent=2))
    else:
        for label, rows in ((args.baseline, before), ("working tree", after)):
            counts = collections.Counter(row[2] for row in rows)
            print(f"{label}: {len(rows)} total ({counts['unwrap']} unwrap, {counts['expect']} expect)")
        for path, line, method in after:
            print(f"{path}:{line}: {method}")


if __name__ == "__main__":
    main()

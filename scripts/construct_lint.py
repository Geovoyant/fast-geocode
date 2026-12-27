import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from comment_lint import PARSER, Problem, run, text

BUILT_ONLY_IN = {
    "Error::IoPath": (
        "src/error.rs",
        "`.at(action, path)` from `crate::error::IoPathExt`, or `Error::io_path(action, path, source)`",
    ),
}
PATTERN_MACROS = {"matches"}


def last_segment(path):
    return path.rsplit("::", 1)[-1]


def macro_name(tree):
    parent = tree.parent
    if parent is not None and parent.type == "macro_invocation":
        return last_segment(text(parent.child_by_field_name("macro")))
    bang = tree.prev_sibling
    if bang is not None and bang.type == "!" and bang.prev_sibling is not None:
        return text(bang.prev_sibling)
    return None


def in_pattern_position(name):
    node, tree = name, name.parent
    while tree is not None and tree.type == "token_tree":
        if macro_name(tree) in PATTERN_MACROS:
            comma = next((child for child in tree.children if child.type == ","), None)
            guard = next(
                (child for child in tree.children if child.type == "if" and comma is not None and child.start_byte > comma.start_byte),
                None,
            )
            after_comma = comma is not None and comma.end_byte <= node.start_byte
            before_guard = guard is None or node.end_byte <= guard.start_byte
            return after_comma and before_guard
        node, tree = tree, tree.parent
    return False


def built(root):
    stack = [root]
    while stack:
        node = stack.pop()
        stack.extend(node.children)
        if node.type == "struct_expression":
            name = node.child_by_field_name("name")
            yield name, last_segment(text(name))
        elif node.type == "identifier" and node.parent is not None and node.parent.type == "token_tree":
            body = node.next_sibling
            if body is not None and body.type == "token_tree" and text(body).startswith("{"):
                if not in_pattern_position(node):
                    yield node, text(node)


def lint_source(source, display):
    variants = {last_segment(key): (key, owner, helper) for key, (owner, helper) in BUILT_ONLY_IN.items()}
    problems = []
    for node, name in built(PARSER.parse(source).root_node):
        if name not in variants:
            continue
        key, owner, helper = variants[name]
        if display == owner:
            continue
        line = node.start_point.row + 1
        problems.append(Problem(display, line, f"builds `{key}` by hand; use {helper}"))
    return sorted(problems, key=lambda problem: problem.line)


def lint(root, paths):
    root = Path(root)
    problems = []
    for relative in paths:
        problems += lint_source((root / relative).read_bytes(), relative)
    return problems


if __name__ == "__main__":
    sys.exit(run(lint, "value(s) built by hand; build each with the helper its line names.", sys.argv[1:]))

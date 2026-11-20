"""Resolve only context values known for the GUI cache, without stack guesses."""
from item_icon_errors import Unsupported

# Actual26.3 ItemDisplayContext.VALUE_CODEC, exercised by the native oracle.
DISPLAY_CONTEXTS = frozenset(("none", "thirdperson_lefthand", "thirdperson_righthand",
    "firstperson_lefthand", "firstperson_righthand", "head", "gui", "ground", "fixed", "on_shelf"))


def select_display_context(node, context="gui"):
    if context not in DISPLAY_CONTEXTS:
        raise Unsupported("unknown display context")
    cases = node.get("cases")
    if not isinstance(cases, list) or not cases or len(cases) > 4096:
        raise Unsupported("invalid or oversized display-context cases")
    selected, seen = None, set()
    for index, case in enumerate(cases):
        if not isinstance(case, dict):
            raise Unsupported("invalid display-context case")
        values = case.get("when")
        values = [values] if isinstance(values, str) else values
        if not isinstance(values, list) or not values or any(not isinstance(v, str) or v not in DISPLAY_CONTEXTS for v in values):
            raise Unsupported("invalid display-context case values")
        for value in values:
            if value in seen:
                raise Unsupported("duplicate display-context case value")
            seen.add(value)
        if not isinstance(case.get("model"), dict):
            raise Unsupported("missing display-context case model")
        if context in values:
            selected = ("case:" + str(index), case["model"])
    if selected is None:
        fallback = node.get("fallback")
        if not isinstance(fallback, dict):
            raise Unsupported("display context requires missing-item fallback")
        selected = ("fallback", fallback)
    return selected


def resolve_gui_node(node):
    for _ in range(64):
        if not isinstance(node, dict):
            raise Unsupported("item node must be an object")
        if "transformation" in node:
            raise Unsupported("item node transformation requires composed model poses")
        if node.get("type") != "minecraft:select" or node.get("property") != "minecraft:display_context":
            return node
        _, node = select_display_context(node, "gui")
    raise Unsupported("item selector depth exceeds bound")

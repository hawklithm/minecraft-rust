import re, sys
sys.stdout.reconfigure(encoding="utf-8")
J = r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft"
E = open(f"{J}\\world\\item\\enchantment\\Enchantments.java", encoding="utf-8").read()

# key list: CONST = key("path")
keys = dict(re.findall(r'public static final ResourceKey<Enchantment> (\w+) = key\("([^"]+)"\);', E))
print("enchantment keys:", len(keys))

def balanced(text, start):
    """text[start] must be '('; return inner content up to matching ')'."""
    depth = 0
    for i in range(start, len(text)):
        if text[i] == "(":
            depth += 1
        elif text[i] == ")":
            depth -= 1
            if depth == 0:
                return text[start + 1:i]
    raise ValueError("unbalanced")

lines = [l for l in E.splitlines() if "register(context," in l]
print("register lines:", len(lines))

COST = re.compile(r'Enchantment\.(dynamicCost|constantCost)\(([^)]*)\)')
out = []
for l in lines:
    const = re.search(r'register\(context, (\w+),', l).group(1)
    path = keys.get(const, "?")
    # definition(...)
    di = l.index("Enchantment.definition(")
    dargs = balanced(l, l.index("(", di))
    # split top-level args
    args, depth, cur = [], 0, ""
    for ch in dargs:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == "," and depth == 0:
            args.append(cur.strip()); cur = ""
        else:
            cur += ch
    args.append(cur.strip())
    # slots are the tail: all trailing EquipmentSlotGroup.X
    slots = []
    while args and args[-1].startswith("EquipmentSlotGroup."):
        slots.append(args.pop())
    anvil = int(args.pop())
    maxcost_m = COST.search(args.pop())
    mincost_m = COST.search(args.pop())
    maxlevel = int(args.pop())
    weight = int(args.pop())
    tags = [re.search(r'ItemTags\.(\w+)', a).group(1) for a in args]
    cost = lambda m: ("dyn", int(m.group(2).split(",")[0]), int(m.group(2).split(",")[1])) if m.group(1) == "dynamicCost" else ("const", int(m.group(2)), 0)
    exclusive = re.findall(r'EnchantmentTags\.(\w+)', l[l.index("exclusiveWith("):]) if "exclusiveWith(" in l else []
    # curse flag: BINDING_CURSE / VANISHING_CURSE use .cursed()
    # curse semantics live in effect components (PREVENT_ARMOR_CHANGE / PREVENT_EQUIPMENT_DROP)
    cursed = path in ("binding_curse", "vanishing_curse")
    out.append((const, path, tags, weight, maxlevel, cost(mincost_m), cost(maxcost_m), anvil, slots, exclusive, cursed))
    if path == "?" or maxlevel is None:
        print("PARSE ISSUE:", const)

with open(r"D:\workspace\re_minecraft\work\enchantments_full.txt", "w", encoding="utf-8") as f:
    for i, (const, path, tags, w, ml, mc1, mc2, anvil, slots, ex, cur) in enumerate(out):
        f.write(f"{i}\t{path}\t{'+'.join(tags)}\t{w}\t{ml}\t{mc1[0]}:{mc1[1]},{mc1[2]}\t{mc2[0]}:{mc2[1]},{mc2[2]}\t{anvil}\t{'+'.join(s.split('.')[1] for s in slots)}\t{'+'.join(ex)}\t{1 if cur else 0}\n")
print("parsed:", len(out))
for r in out[:4] + out[-2:]:
    print(r[1], r[3], r[4], r[5], r[6], r[7], r[8], r[9], r[10])

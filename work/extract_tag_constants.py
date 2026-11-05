import re, sys, os
sys.stdout.reconfigure(encoding="utf-8")
J = r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft"
T = f"{J}\\tags"
R = open(f"{J}\\core\\registries\\Registries.java", encoding="utf-8").read()

# registry const -> JSON dir (from createRegistryKey literals)
reg2dir = dict(re.findall(r'createRegistryKey\("([^"]+)"\)\);', R))
# map registry constant name to dir by re-parsing declarations
decl = re.findall(r'public static final ResourceKey<Registry<[\w<>, ?]+>> (\w+) = createRegistryKey\("([^"]+)"\);', R)
reg2dir = dict(decl)
reg2dir["ITEM"] = "item"  # Registries.ITEM = createRegistryKey(DecoratedPotBlockEntity.TAG_ITEM), TAG_ITEM="item"
print("registries mapped:", len(reg2dir))

# BlockItemTags: const -> (block_path, item_path)
B = open(f"{T}\\BlockItemTags.java", encoding="utf-8").read()
bit = {}
for m in re.finditer(r'public static final BlockItemTagId (\w+) = BlockItemTagId\.create\("([^"]+)"(, "([^"]+)")?\);', B):
    block_p, item_p = m.group(2), m.group(4) or m.group(2)
    bit[m.group(1)] = (block_p, item_p)
print("BlockItemTags:", len(bit), "two-arg:", [k for k, v in bit.items() if v[0] != v[1]])

SKIP = {"TagBuilder", "TagEntry", "TagFile", "TagKey", "TagLoader", "TagNetworkSerialization", "package-info", "BlockItemTagId", "BlockItemTags"}
rows = []
for fn in sorted(os.listdir(T)):
    stem = fn[:-5]
    if stem in SKIP or not fn.endswith(".java"):
        continue
    src = open(f"{T}\\{fn}", encoding="utf-8").read()
    helpers = {}
    for hm in re.finditer(r'private static TagKey<[\w<>, ?]+> (\w+)\(final String name\) \{[^}]*Registries\.(\w+)', src):
        helpers[hm.group(1)] = hm.group(2)
    file_rows = []
    for cm in re.finditer(r'public static final TagKey<[\w<>, ?]+> (\w+) = (bind|create)\("([^"]+)"\);', src):
        const, helper, path = cm.group(1), cm.group(2), cm.group(3)
        reg = helpers.get(helper, "?")
        file_rows.append((reg2dir.get(reg, "?"), const, path))
    for dm in re.finditer(r'public static final TagKey<[\w<>, ?]+> (\w+) = BlockItemTags\.(\w+)\.(item|block)\(\);', src):
        const, bconst, which = dm.group(1), dm.group(2), dm.group(3)
        bp, ip = bit.get(bconst, ("?", "?"))
        file_rows.append(("item" if which == "item" else "block", const, ip if which == "item" else bp))
    rows.extend(file_rows)

print("tag constants:", len(rows))
unknown = [r for r in rows if r[2] == "?" or r[0] == "?"]
print("unresolved:", unknown if unknown else "none")
with open(r"D:\workspace\re_minecraft\work\tag_constants_full.txt", "w", encoding="utf-8") as f:
    for d, c, p in rows:
        f.write(f"{d}\t{c}\t{p}\n")
import collections
cnt = collections.Counter(d for d, _, _ in rows)
for k, v in sorted(cnt.items()):
    print(f"  {k}: {v}")

import re, sys
sys.stdout.reconfigure(encoding="utf-8")
J = r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft"
TYPES = open(f"{J}\\world\\entity\\EntityTypes.java", encoding="utf-8").read()
IDS = open(f"{J}\\world\\entity\\EntityTypeIds.java", encoding="utf-8").read()

# const name -> path
const2path = dict(re.findall(r'public static final ResourceKey<EntityType<\?>> (\w+) = create\(([^)]+)\);', IDS))
const2path = {k: v.strip() for k, v in const2path.items()}
# resolve special constants
def resolve(expr):
    expr = expr.strip()
    if expr.startswith('"') and expr.endswith('"'):
        return expr[1:-1]
    if expr == "DecoratedPotBlockEntity.TAG_ITEM":
        return "item"  # TAG_ITEM = "item" (verified in DecoratedPotBlockEntity.java L29)
    raise ValueError(f"unresolved id expression: {expr}")
paths = {k: resolve(v) for k, v in const2path.items()}
print("entity type ids:", len(paths))

# split EntityTypes.java into register statements
body = TYPES.split("public class EntityTypes{")[1] if "public class EntityTypes{" in TYPES else TYPES
stmts = re.findall(r'public static final EntityType<\w+> (\w+) = register\((?:[^;]|;\s*return|})+?;', body)
# safer: split by 'public static final EntityType<' and cut at ';\n' boundaries of register calls
parts = re.split(r'\n    public static final EntityType<', body)[1:]
out = []
unresolved = []
for p in parts:
    name = p.split("> ", 1)[1].split(" = ")[0].strip()
    if name in ("OP_ONLY_CUSTOM_DATA",):
        continue
    stmt = p.split("\n    private", 1)[0].split("\n    static final", 1)[0].split("\n    public static final EntityType<", 1)[0]
    stmt = stmt[:stmt.rfind(");") + 2]
    ref = re.search(r'register\(EntityTypeIds\.(\w+),', p)
    if not ref:
        unresolved.append(f"{name}: no EntityTypeIds ref"); continue
    refc = ref.group(1)
    path = paths.get(refc, "?")
    if path == "?":
        unresolved.append(f"{name}: id {refc} not found"); continue
    cat = re.search(r'MobCategory\.(\w+)', p)
    cat = cat.group(1) if cat else "?"
    def num(pat):
        m = re.search(pat, p)
        return float(m.group(1)) if m else None
    w = num(r'sized\(([\d.]+)f,'); h = num(r'sized\((?:[\d.]+|MAGIC_HORSE_WIDTH)f, ([\d.]+)f\)')
    if w is None or h is None:
        # MAGIC_HORSE_WIDTH constant
        m = re.search(r'sized\((\w+), ([\d.]+)f\)|sized\(([\d.]+)f, (\w+)\)', p)
        if m:
            if m.group(1): w, h = 1.3964844, float(m.group(2))  # MAGIC_HORSE_WIDTH=1.3964844f (EntityTypes L207)
            else: w, h = float(m.group(3)), 1.3964844
    eye = num(r'eyeHeight\(([\d.]+)f\)')
    if eye is None: eye = num(r'eyeHeight\(([\d.]+)f\)')
    # eyeHeight on Vec3 attachments (Vec3) — skip
    track = num(r'clientTrackingRange\((\d+)\)')
    up = num(r'updateInterval\((\d+)\)')
    no_up = "noUpdateInterval()" in p
    flags = []
    for f, k in [("notInPeaceful()", "peaceful"), ("noSave()", "save"), ("noSummon()", "summon"),
                 ("fireImmune()", "fire"), ("dontTrackDeltas()", "deltas"), ("canSpawnFarFromPlayer()", "farspawn")]:
        if f in p: flags.append(k)
    sds = num(r'spawnDimensionsScale\(([\d.]+)f\)')
    out.append(dict(idx=len(out), const=name, path=path, cat=cat, w=w, h=h, eye=eye,
                    track=int(track) if track else 5,
                    up=int(up) if up else (0xFFFFFFFF if no_up else 3),
                    flags=",".join(flags), sds=sds))
    if track is not None and up is None and not no_up:
        pass
missing = [o["const"] for o in out if o["w"] is None or o["h"] is None or o["cat"] == "?" or o["track"] is None]
print("parsed:", len(out), "missing fields:", missing, "unresolved:", unresolved)
with open(r"D:\workspace\re_minecraft\work\entity_types_full.txt", "w", encoding="utf-8") as f:
    for o in out:
        f.write(f"{o['idx']}\t{o['path']}\t{o['cat']}\t{o['w']}\t{o['h']}\t{o['eye']}\t{o['track']}\t{o['up']}\t{o['flags']}\t{o['sds']}\n")
# metadata serializers (registration order from static block)
S = open(f"{J}\\network\\syncher\\EntityDataSerializers.java", encoding="utf-8").read()
static = S.split("static {")[1].split("}")[0]
order = re.findall(r'registerSerializer\((\w+)\);', static)
with open(r"D:\workspace\re_minecraft\work\entity_data_serializers_order.txt", "w", encoding="utf-8") as f:
    for i, n in enumerate(order):
        f.write(f"{i}\t{n}\n")
print("serializers:", len(order), order[:8], "...", order[-3:])

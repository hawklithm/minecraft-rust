import re, sys
sys.stdout.reconfigure(encoding="utf-8")
J = r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft"
M = open(f"{J}\\world\\effect\\MobEffects.java", encoding="utf-8").read()
lines = [l for l in M.splitlines() if "register(" in l and "new " in l]
print("effect lines:", len(lines))
out = []
for l in lines:
    path = re.search(r'register\("([^"]+)"', l).group(1)
    cm = re.search(r'MobEffectCategory\.(\w+), (\d+)', l)
    cat, color = cm.group(1), int(cm.group(2))
    mods = re.findall(r'addAttributeModifier\(Attributes\.(\w+), Identifier\.withDefaultNamespace\("([^"]+)"\), (-?[\d.]+)[df]?, AttributeModifier\.Operation\.(\w+)\)', l)
    out.append((path, cat, color, mods))
with open(r"D:\workspace\re_minecraft\work\mob_effects_full.txt", "w", encoding="utf-8") as f:
    for i, (p, c, col, mods) in enumerate(out):
        f.write(f"{i}\t{p}\t{c}\t{col}\t" + ";".join(f"{a}|{n}|{v}|{o}" for a, n, v, o in mods) + "\n")
print("effects:", len(out))
for p, c, col, mods in out[:5]:
    print(p, c, hex(col), mods)
nomods = [p for p, c, col, mods in out if not mods]
print("effects without attribute modifiers:", nomods)

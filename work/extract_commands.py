import re, sys, os
sys.stdout.reconfigure(encoding="utf-8")
C = r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft\server\commands"
LEVELS = {"LEVEL_ALL": "all", "LEVEL_MODERATORS": "moderators", "LEVEL_GAMEMASTERS": "gamemasters",
          "LEVEL_ADMINS": "admins", "LEVEL_OWNERS": "owners"}
out = []
for fn in sorted(os.listdir(C)):
    if not fn.endswith(".java"):
        continue
    src = open(os.path.join(C, fn), encoding="utf-8").read()
    # root registrations: dispatcher.register(Commands.literal("name") ...
    for m in re.finditer(r'dispatcher\.register\(Commands\.literal\("([a-z_]+)"\)', src):
        name = m.group(1)
        tail = src[m.end():m.end() + 400]
        lvl = "none"
        rm = re.search(r'requires\((?:Commands\.)?hasPermission\(Commands\.(LEVEL_\w+)\)|requires\(Commands\.(LEVEL_\w+)\)', tail)
        if rm:
            lvl = LEVELS.get(rm.group(1) or rm.group(2), rm.group(0))
        out.append((name, lvl, fn))
# dedupe (a file may register the same literal twice for aliases)
seen = {}
for name, lvl, fn in out:
    if name not in seen:
        seen[name] = (lvl, fn)
rows = sorted(seen.items())
with open(r"D:\workspace\re_minecraft\work\root_commands_full.txt", "w", encoding="utf-8") as f:
    for i, (name, (lvl, fn)) in enumerate(rows):
        f.write(f"{i}\t{name}\t{lvl}\t{fn}\n")
print("root commands:", len(rows))
for name, (lvl, fn) in rows:
    print(f"  {name}  [{lvl}]  ({fn[:-5]})")
